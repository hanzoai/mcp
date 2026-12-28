//! Every Linux act on a real desktop, each checked from outside: by what a
//! window of ours receives, what the X server says, or what the application
//! prints. They send input, so they refuse the displays a person sits at.
//!
//!   DISPLAY=:93 cargo test --release --test linux -- --ignored --test-threads=1
//!
//! The desktop needs a window manager, the accessibility and session buses, a
//! gnome-terminal window, `zenity`, `xdotool`, `chrome` on the path and the
//! models `read` names.

#![cfg(target_os = "linux")]

use anyhow::{anyhow, bail, Context, Result};
use hanzo_computer::{native, Act, Button, Element, Native, Rect, Role, Shape, Window};
use std::collections::HashMap;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use zbus::zvariant::{OwnedValue, Value};

fn private() {
    let display = std::env::var("DISPLAY").unwrap_or_default();
    assert!(
        !display.is_empty() && ![":0", ":1"].contains(&display.split('.').next().unwrap_or_default()),
        "these tests send input: run them on a private display, not {display:?}"
    );
}

fn desk() -> Box<dyn Native> {
    private();
    native().expect("a desktop")
}

/// Sleeps on the desktop's own changes until `found` answers.
fn expect<T>(desk: &mut dyn Native, what: &str, mut found: impl FnMut(&mut dyn Native) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(t) = found(desk) {
            return t;
        }
        assert!(Instant::now() < end, "never saw {what}");
        desk.wait(Duration::from_millis(100)).expect("wait");
    }
}

fn titled(desk: &mut dyn Native, title: &str) -> Window {
    expect(desk, title, |d| d.windows().ok()?.into_iter().find(|w| w.title.contains(title)))
}

fn control(desk: &mut dyn Native, window: u64, what: &str, fits: impl Fn(&Element) -> bool) -> Element {
    expect(desk, what, |d| d.look(Some(window)).ok()?.elements.into_iter().find(|e| fits(e)))
}

/// A process that does not outlive its test.
struct Run(Child);

impl Run {
    fn new(program: &str, args: &[&str]) -> Self {
        let child = Command::new(program)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("{program}: {e}"));
        Self(child)
    }

    /// What it printed, once it has ended on its own.
    fn said(&mut self) -> String {
        let end = Instant::now() + Duration::from_secs(10);
        while self.0.try_wait().expect("wait").is_none() {
            assert!(Instant::now() < end, "it did not end");
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut out = String::new();
        self.0.stdout.take().expect("piped").read_to_string(&mut out).expect("text");
        out.trim().to_owned()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(program: &str, args: &[&str]) {
    assert!(Command::new(program).args(args).status().expect(program).success(), "{program} {args:?}");
}

struct Pane {
    x: RustConnection,
    root: u32,
    window: u32,
}

impl Pane {
    /// A window of ours. `managed` ones go to the window manager, take close
    /// requests if asked to, and can be shaped; others lie on top.
    fn new(title: &str, at: Rect, managed: bool, closes: bool) -> Result<Self> {
        let (x, n) = x11rb::connect(None)?;
        let s = &x.setup().roots[n];
        let (root, white) = (s.root, s.white_pixel);
        let window = x.generate_id()?;
        let on = CreateWindowAux::new().override_redirect(u32::from(!managed)).background_pixel(white).event_mask(
            EventMask::BUTTON_PRESS
                | EventMask::BUTTON_RELEASE
                | EventMask::BUTTON_MOTION
                | EventMask::KEY_PRESS
                | EventMask::KEY_RELEASE
                | EventMask::EXPOSURE,
        );
        let (w, h) = (at.w as u16, at.h as u16);
        x.create_window(0, window, root, at.x as i16, at.y as i16, w, h, 0, WindowClass::INPUT_OUTPUT, 0, &on)?;
        let me = Self { x, root, window };
        me.title(title)?;
        me.x.change_property8(PropMode::REPLACE, window, AtomEnum::WM_CLASS, AtomEnum::STRING, b"pane\0Pane\0")?;
        if closes {
            let delete = me.atom("WM_DELETE_WINDOW")?;
            let protocols = me.atom("WM_PROTOCOLS")?;
            me.x.change_property32(PropMode::REPLACE, window, protocols, AtomEnum::ATOM, &[delete])?;
        }
        me.x.map_window(window)?;
        me.x.flush()?;
        while !matches!(me.x.wait_for_event()?, Event::Expose(_)) {}
        Ok(me)
    }

    fn atom(&self, name: &str) -> Result<u32> {
        Ok(self.x.intern_atom(false, name.as_bytes())?.reply()?.atom)
    }

    fn title(&self, title: &str) -> Result<()> {
        let (name, utf8) = (self.atom("_NET_WM_NAME")?, self.atom("UTF8_STRING")?);
        self.x.change_property8(PropMode::REPLACE, self.window, name, utf8, title.as_bytes())?;
        self.x.flush()?;
        Ok(())
    }

    fn property(&self, name: &str, value: &str) -> Result<()> {
        let atom = self.atom(name)?;
        self.x.change_property8(PropMode::REPLACE, self.window, atom, AtomEnum::STRING, value.as_bytes())?;
        self.x.flush()?;
        Ok(())
    }

    fn focus(&self) -> Result<()> {
        self.x.set_input_focus(InputFocus::PARENT, self.window, x11rb::CURRENT_TIME)?.check()?;
        Ok(())
    }

    /// The next event `pick` wants.
    fn next<T>(&self, mut pick: impl FnMut(&Event) -> Option<T>) -> Result<T> {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match self.x.poll_for_event()? {
                Some(event) => {
                    if let Some(t) = pick(&event) {
                        return Ok(t);
                    }
                }
                None if Instant::now() > end => bail!("the event never came"),
                None => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    }

    fn states(&self) -> Result<Vec<String>> {
        let state = self.atom("_NET_WM_STATE")?;
        let r = self.x.get_property(false, self.window, state, AtomEnum::ATOM, 0, 64)?.reply()?;
        r.value32()
            .into_iter()
            .flatten()
            .map(|a| Ok(String::from_utf8_lossy(&self.x.get_atom_name(a)?.reply()?.name).into_owned()))
            .collect()
    }

    fn at(&self) -> Result<Rect> {
        let g = self.x.get_geometry(self.window)?.reply()?;
        let p = self.x.translate_coordinates(self.window, self.root, 0, 0)?.reply()?;
        Ok(Rect { x: p.dst_x.into(), y: p.dst_y.into(), w: g.width.into(), h: g.height.into() })
    }

    fn down(&self, keysym: u32) -> Result<bool> {
        let s = self.x.setup();
        let r = self.x.get_keyboard_mapping(s.min_keycode, s.max_keycode - s.min_keycode + 1)?.reply()?;
        let per = usize::from(r.keysyms_per_keycode);
        let at = r.keysyms.chunks(per).position(|c| c.contains(&keysym)).context("no such key")?;
        let code = usize::from(s.min_keycode) + at;
        let keys = self.x.query_keymap()?.reply()?.keys;
        Ok(keys[code / 8] & (1 << (code % 8)) != 0)
    }
}

const PANE: Rect = Rect { x: 40, y: 40, w: 400, h: 300 };
const SHIFT: u32 = 0xffe1;

fn keys(k: &[&str]) -> Vec<String> {
    k.iter().map(|k| (*k).to_owned()).collect()
}

#[test]
#[ignore = "needs a private desktop"]
fn a_held_key_stays_down_until_released_or_dropped() -> Result<()> {
    let mut desk = desk();
    let pane = Pane::new("hold", PANE, false, false)?;
    desk.act(&Act::Hold { chord: keys(&["shift"]) })?;
    assert!(pane.down(SHIFT)?);
    // Typing and chords leave it down.
    pane.focus()?;
    desk.act(&Act::Type { text: "A".into() })?;
    desk.act(&Act::Keys { chord: keys(&["shift", "a"]) })?;
    assert!(pane.down(SHIFT)?);
    desk.act(&Act::Release { chord: keys(&["shift"]) })?;
    assert!(!pane.down(SHIFT)?);
    desk.act(&Act::Hold { chord: keys(&["ctrl", "shift"]) })?;
    assert!(pane.down(SHIFT)?);
    drop(desk);
    assert!(!pane.down(SHIFT)? && !pane.down(0xffe3)?, "a key outlived its holder");
    Ok(())
}

#[test]
#[ignore = "needs a private desktop"]
fn any_button_drags_and_the_wheel_goes_sideways() -> Result<()> {
    let mut desk = desk();
    let pane = Pane::new("drag", PANE, false, false)?;
    for (button, number) in [(Button::Left, 1), (Button::Middle, 2), (Button::Right, 3)] {
        desk.act(&Act::Drag { from: (60, 60), to: (300, 200), button })?;
        let from = pane.next(|e| match e {
            Event::ButtonPress(b) if b.detail == number => Some((b.root_x, b.root_y)),
            _ => None,
        })?;
        let to = pane.next(|e| match e {
            Event::ButtonRelease(b) if b.detail == number => Some((b.root_x, b.root_y)),
            _ => None,
        })?;
        assert_eq!((from, to), ((60, 60), (300, 200)));
    }
    desk.act(&Act::Scroll { x: 100, y: 100, lines: 0, across: 2 })?;
    desk.act(&Act::Scroll { x: 100, y: 100, lines: 0, across: -1 })?;
    desk.act(&Act::Scroll { x: 100, y: 100, lines: 1, across: 0 })?;
    let pressed = |e: &Event| match e {
        Event::ButtonPress(b) => Some(b.detail),
        _ => None,
    };
    let got = [pane.next(pressed)?, pane.next(pressed)?, pane.next(pressed)?, pane.next(pressed)?];
    assert_eq!(got, [7, 7, 6, 4]);
    Ok(())
}

#[test]
#[ignore = "needs a private desktop"]
fn set_replaces_text_and_slides_a_slider() -> Result<()> {
    let mut desk = desk();
    let cases: [(&[&str], &str, Role, &str); 3] = [
        (&["--entry", "--entry-text=old words"], "set-entry", Role::Field, "new — ünïcode words"),
        (&["--password"], "set-secret", Role::Field, "hunter2 ✓"),
        (&["--scale", "--value=20"], "set-scale", Role::Slider, "73"),
    ];
    for (kind, title, role, value) in cases {
        let mut args = kind.to_vec();
        let named = format!("--title={title}");
        args.push(&named);
        let mut zenity = Run::new("zenity", &args);
        let window = titled(desk.as_mut(), title);
        let field = control(desk.as_mut(), window.id, "the control", |e| e.role == role);
        desk.act(&Act::Set { element: field.id, value: value.into() })?;
        if role == Role::Slider {
            let refused = desk.act(&Act::Set { element: field.id, value: "1000".into() });
            assert!(refused.unwrap_err().to_string().contains("from 0 to 100"));
        }
        let ok = control(desk.as_mut(), window.id, "OK", |e| e.role == Role::Button && e.name == "OK");
        desk.act(&Act::Press { element: ok.id })?;
        assert_eq!(zenity.said(), value, "{title}");
    }
    Ok(())
}

#[test]
#[ignore = "needs a private desktop with a window manager"]
fn a_window_is_shaped_placed_and_asked_to_close() -> Result<()> {
    let mut desk = desk();
    let pane = Pane::new("shape-me", PANE, true, true)?;
    let id = titled(desk.as_mut(), "shape-me").id;
    assert_eq!(id, u64::from(pane.window));
    let max = ["_NET_WM_STATE_MAXIMIZED_HORZ", "_NET_WM_STATE_MAXIMIZED_VERT"];
    let shaped = |desk: &mut dyn Native, shape| desk.act(&Act::Shape { window: id, shape });
    shaped(desk.as_mut(), Shape::Maximized)?;
    assert!(max.iter().all(|m| pane.states().unwrap().iter().any(|s| s == m)) && pane.at()?.w > 1500);
    shaped(desk.as_mut(), Shape::Full)?;
    assert!(pane.states()?.iter().any(|s| s == "_NET_WM_STATE_FULLSCREEN"));
    assert_eq!(pane.at()?, Rect { x: 0, y: 0, w: 1600, h: 1000 });
    shaped(desk.as_mut(), Shape::Minimized)?;
    let seen = pane.x.get_window_attributes(pane.window)?.reply()?.map_state;
    assert!(pane.states()?.iter().any(|s| s == "_NET_WM_STATE_HIDDEN") && seen != MapState::VIEWABLE);
    shaped(desk.as_mut(), Shape::Normal)?;
    assert!(pane.states()?.iter().all(|s| !s.contains("MAXIMIZED") && !s.contains("FULL") && !s.contains("HIDDEN")));
    for rect in [Rect { x: 200, y: 150, w: 640, h: 480 }, Rect { x: 90, y: 300, w: 300, h: 200 }] {
        desk.act(&Act::Place { window: id, rect })?;
        assert_eq!(pane.at()?, rect);
    }
    desk.act(&Act::Close { window: id })?;
    let delete = pane.atom("WM_DELETE_WINDOW")?;
    pane.next(|e| match e {
        Event::ClientMessage(m) => (m.data.as_data32()[0] == delete).then_some(()),
        _ => None,
    })?;

    let stubborn = Pane::new("no-close", PANE, true, false)?;
    let other = titled(desk.as_mut(), "no-close").id;
    assert!(desk.act(&Act::Close { window: other }).unwrap_err().to_string().contains("never killed"));
    assert!(stubborn.at().is_ok());
    assert!(desk.act(&Act::Close { window: 7 }).unwrap_err().to_string().contains("gone"));
    Ok(())
}

#[test]
#[ignore = "needs a private desktop"]
fn screens_are_the_monitors_randr_lists() -> Result<()> {
    let mut desk = desk();
    let said = String::from_utf8(Command::new("xrandr").arg("--listmonitors").output()?.stdout)?;
    let screens = desk.screens()?;
    assert_eq!(said.lines().next(), Some(format!("Monitors: {}", screens.len()).as_str()));
    let main = &screens[0];
    assert_eq!((main.rect.x, main.rect.y, main.scale), (0, 0, 100));
    assert_eq!((main.rect.w, main.rect.h), desk.screen()?);
    assert!(said.contains(&main.name), "{said}");
    Ok(())
}

#[test]
#[ignore = "needs a private desktop"]
fn over_is_what_a_click_reaches() -> Result<()> {
    let mut desk = desk();
    let under = Pane::new("under", PANE, false, false)?;
    let top = Pane::new("top", Rect { x: 100, y: 100, w: 100, h: 100 }, false, false)?;
    assert_eq!(desk.over(150, 150)?, Some(u64::from(top.window)));
    assert_eq!(desk.over(60, 60)?, Some(u64::from(under.window)));
    // A window that takes no input lets the click through.
    top.x.shape_rectangles(shape::SO::SET, shape::SK::INPUT, ClipOrdering::UNSORTED, top.window, 0, 0, &[])?.check()?;
    assert_eq!(desk.over(150, 150)?, Some(u64::from(under.window)));
    desk.act(&Act::Click { x: 150, y: 150, button: Button::Left, count: 1 })?;
    under.next(|e| matches!(e, Event::ButtonPress(_)).then_some(()))?;
    // A managed window is named by itself, not by its frame.
    let managed = Pane::new("managed", Rect { x: 700, y: 500, w: 200, h: 100 }, true, true)?;
    let shown = titled(desk.as_mut(), "managed");
    let (x, y) = shown.rect.center();
    assert_eq!(desk.over(x, y)?, Some(u64::from(managed.window)));
    Ok(())
}

/// The windows a person would see appear, menus included.
fn showing(pane: &Pane) -> Result<usize> {
    let mut n = 0;
    for w in pane.x.query_tree(pane.root)?.reply()?.children {
        n += usize::from(pane.x.get_window_attributes(w)?.reply()?.map_state == MapState::VIEWABLE);
    }
    Ok(n)
}

#[test]
#[ignore = "needs a private desktop with a gnome-terminal window"]
fn closed_menus_are_listed_and_run_and_new_terminals_are_heard_of() -> Result<()> {
    let mut desk = desk();
    let pane = Pane::new("menu-witness", Rect { x: 1500, y: 900, w: 50, h: 50 }, false, false)?;
    let window = expect(desk.as_mut(), "a terminal window", |d| {
        d.windows().ok()?.into_iter().find(|w| w.app.to_lowercase().contains("gnome-terminal"))
    });
    let before = showing(&pane)?;
    let menu = desk.menu(Some(window.id))?;
    assert_eq!(showing(&pane)?, before, "reading a menu opened something");
    let find = |menu: &[Element], name: &str| menu.iter().find(|e| e.name.starts_with(name)).cloned();
    let new = find(&menu, "New Tab").context("no New Tab")?;
    assert!(new.within.iter().any(|w| w == "File") && new.enabled && !new.showing, "{new:?}");
    let locked = find(&menu, "Read-Only").context("no Read-Only")?;
    assert_eq!(locked.on, Some(false), "{locked:?}");

    let count = expect(desk.as_mut(), "the terminals", |d| d.terminals().ok().filter(|t| !t.is_empty())).len();
    desk.act(&Act::Press { element: locked.id })?;
    expect(desk.as_mut(), "Read-Only on", |d| find(&d.menu(Some(window.id)).ok()?, "Read-Only")?.on?.then_some(()));
    desk.act(&Act::Press { element: locked.id })?;
    expect(desk.as_mut(), "Read-Only off", |d| (!find(&d.menu(Some(window.id)).ok()?, "Read-Only")?.on?).then_some(()));

    desk.act(&Act::Press { element: new.id })?;
    let tabs = expect(desk.as_mut(), "the new tab", |d| d.terminals().ok().filter(|t| t.len() == count + 1));
    let fresh = tabs.iter().find(|t| t.focused && t.showing).context("no focused terminal")?.id;
    desk.act(&Act::Reach { element: fresh })?;
    desk.act(&Act::Type { text: "exit\n".into() })?;
    expect(desk.as_mut(), "the tab gone", |d| d.terminals().ok().filter(|t| t.len() == count));
    Ok(())
}

#[test]
#[ignore = "needs a private desktop with a gnome-terminal window"]
fn an_application_that_does_not_answer_holds_up_nobody() -> Result<()> {
    private();
    let mut first = desk();
    let zenity = Run::new("zenity", &["--info", "--title=stuck", "--text=stuck"]);
    titled(first.as_mut(), "stuck");
    let all = expect(first.as_mut(), "the terminals", |d| d.terminals().ok().filter(|t| !t.is_empty())).len();
    run("kill", &["-STOP", &zenity.0.id().to_string()]);
    // A new one, which has to read every application, the stopped one too.
    let mut desk = desk();
    let mut took = Vec::new();
    for _ in 0..4 {
        let t = Instant::now();
        let n = desk.terminals()?.len();
        took.push((t.elapsed(), n));
    }
    run("kill", &["-CONT", &zenity.0.id().to_string()]);
    println!("with one application stopped: {took:?}");
    assert!(took[0].0 < Duration::from_millis(1300) && took[0].1 == all, "{took:?}");
    assert!(took[1..].iter().all(|(t, n)| *t < Duration::from_millis(200) && *n == all), "{took:?}");
    Ok(())
}

/// A `com.canonical.dbusmenu` and GTK's menu and action exports, which record
/// what was run.
#[derive(Clone, Default)]
struct Served(Arc<Mutex<Vec<String>>>);

type Props = HashMap<String, OwnedValue>;
type Node = (i32, Props, Vec<OwnedValue>);

fn props(pairs: &[(&str, Value<'_>)]) -> Props {
    pairs.iter().map(|(k, v)| (k.to_string(), v.try_to_owned().expect("value"))).collect()
}

fn entry(id: i32, pairs: &[(&str, Value<'_>)], children: Vec<OwnedValue>) -> OwnedValue {
    Value::new((id, props(pairs), children)).try_to_owned().expect("entry")
}

struct Bar(Served);

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl Bar {
    fn get_layout(&self, _parent: i32, _depth: i32, _names: Vec<String>) -> (u32, Node) {
        let save = entry(2, &[("label", "_Save".into())], vec![]);
        let off = entry(3, &[("label", "Revert".into()), ("enabled", false.into())], vec![]);
        let wrap = entry(
            4,
            &[("label", "Wrap".into()), ("toggle-type", "checkmark".into()), ("toggle-state", 1i32.into())],
            vec![],
        );
        let file =
            entry(1, &[("label", "_File".into()), ("children-display", "submenu".into())], vec![save, off, wrap]);
        (1, (0, Props::new(), vec![file]))
    }
    fn about_to_show(&self, _id: i32) -> bool {
        false
    }
    fn event(&self, id: i32, kind: String, _data: Value<'_>, _time: u32) {
        self.0 .0.lock().unwrap().push(format!("{kind} {id}"));
    }
}

struct Menus;

#[zbus::interface(name = "org.gtk.Menus")]
impl Menus {
    fn start(&self, groups: Vec<u32>) -> Vec<(u32, u32, Vec<Props>)> {
        let link = |name: &str, group: u32| (name.to_owned(), Value::from((group, 0u32)).try_to_owned().unwrap());
        let mut out = Vec::new();
        if groups.contains(&0) {
            let mut file = props(&[("label", "_Edit".into())]);
            file.extend([link(":submenu", 1)]);
            out.push((0, 0, vec![file]));
        }
        if groups.contains(&1) {
            out.push((
                1,
                0,
                vec![
                    props(&[("label", "_Undo".into()), ("action", "win.undo".into())]),
                    props(&[("label", "Dark".into()), ("action", "app.dark".into())]),
                ],
            ));
        }
        out
    }
    fn end(&self, _groups: Vec<u32>) {}
}

struct Actions(Served, &'static str);

#[zbus::interface(name = "org.gtk.Actions")]
impl Actions {
    fn describe_all(&self) -> HashMap<String, (bool, zbus::zvariant::Signature, Vec<OwnedValue>)> {
        let none = zbus::zvariant::Signature::Unit;
        let value = |v: Value<'_>| vec![v.try_to_owned().unwrap()];
        match self.1 {
            "app" => HashMap::from([("dark".into(), (true, none, value(true.into())))]),
            _ => HashMap::from([("undo".into(), (true, none, Vec::new()))]),
        }
    }
    fn activate(&self, name: String, _with: Vec<Value<'_>>, _data: HashMap<String, Value<'_>>) {
        self.0 .0.lock().unwrap().push(format!("{}.{name}", self.1));
    }
}

#[test]
#[ignore = "needs a private desktop"]
fn exported_menus_are_listed_and_run() -> Result<()> {
    let mut desk = desk();
    let served = Served::default();
    let connection = async_io::block_on(async {
        zbus::connection::Builder::session()?
            .serve_at("/bar", Bar(served.clone()))?
            .serve_at("/menus", Menus)?
            .serve_at("/app", Actions(served.clone(), "app"))?
            .serve_at("/win", Actions(served.clone(), "win"))?
            .build()
            .await
    })?;
    let name = connection.unique_name().context("no name")?.to_string();
    let kde = Pane::new("exports-dbusmenu", PANE, true, true)?;
    kde.property("_KDE_NET_WM_APPMENU_SERVICE_NAME", &name)?;
    kde.property("_KDE_NET_WM_APPMENU_OBJECT_PATH", "/bar")?;
    let gtk = Pane::new("exports-gtk", PANE, true, true)?;
    for (property, value) in [
        ("_GTK_UNIQUE_BUS_NAME", name.as_str()),
        ("_GTK_MENUBAR_OBJECT_PATH", "/menus"),
        ("_GTK_APPLICATION_OBJECT_PATH", "/app"),
        ("_GTK_WINDOW_OBJECT_PATH", "/win"),
    ] {
        gtk.property(property, value)?;
    }
    for (pane, expected) in [
        (&kde, vec![("Save", "File", true, None), ("Revert", "File", false, None), ("Wrap", "File", true, Some(true))]),
        (&gtk, vec![("Undo", "Edit", true, None), ("Dark", "Edit", true, Some(true))]),
    ] {
        let window = expect(desk.as_mut(), "the window", |d| {
            d.windows().ok()?.into_iter().find(|w| w.id == u64::from(pane.window))
        });
        let menu = desk.menu(Some(window.id))?;
        let got: Vec<_> = menu.iter().map(|e| (e.name.as_str(), e.within.join("/"), e.enabled, e.on)).collect();
        let want: Vec<_> = expected.iter().map(|(n, w, e, o)| (*n, w.to_string(), *e, *o)).collect();
        assert_eq!(got, want);
        for item in menu.iter().filter(|e| e.enabled) {
            desk.act(&Act::Press { element: item.id })?;
        }
    }
    let end = Instant::now() + Duration::from_secs(3);
    while served.0.lock().unwrap().len() < 4 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(*served.0.lock().unwrap(), ["clicked 2", "clicked 4", "win.undo", "app.dark"]);
    Ok(())
}

#[test]
#[ignore = "needs a private desktop and the models"]
fn words_are_read_from_pixels_where_they_are() -> Result<()> {
    let mut desk = desk();
    let text = "--text=Harbour lights 4821\nQuiet morning, Oslo";
    let _zenity = Run::new("zenity", &["--info", "--title=reading", "--width=420", text]);
    let window = titled(desk.as_mut(), "reading");
    let label = control(desk.as_mut(), window.id, "the label", |e| e.name.starts_with("Harbour"));
    let began = Instant::now();
    let words = desk.read(Some(window.rect))?;
    println!("read {:?} in {:?}", words.iter().map(|w| &w.text).collect::<Vec<_>>(), began.elapsed());
    for wanted in ["Harbour", "lights", "4821", "Quiet", "Oslo"] {
        let word = words.iter().find(|w| w.text.trim_matches(',') == wanted);
        let word = word.ok_or_else(|| anyhow!("{wanted} was not read"))?;
        let (x, y) = word.rect.center();
        assert!(label.rect.holds(x, y), "{wanted} at {:?}, the label at {:?}", word.rect, label.rect);
    }
    Ok(())
}

const PAGE: &str = r#"<!doctype html><title>page-ready</title><h1>Heading words</h1>
<fieldset><legend>Delivery</legend>
<label><input type=checkbox onchange="document.title='express:'+this.checked" checked> Express</label></fieldset>
<input aria-label="City" value="Oslo" oninput="document.title='city:'+this.value">
<button onclick="document.title='pressed'">Send order</button>
<input type=range aria-label=Level min=0 max=100 value=30 onchange="document.title='level:'+this.value">"#;

#[test]
#[ignore = "needs a private desktop and chrome on the path"]
fn a_chromium_page_is_described_and_driven() -> Result<()> {
    let mut desk = desk();
    let dir = std::env::temp_dir().join(format!("chromium-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("page.html"), PAGE)?;
    let profile = format!("--user-data-dir={}", dir.join("profile").display());
    let url = format!("file://{}", dir.join("page.html").display());
    let chrome = Run::new("chrome", &["--no-sandbox", "--no-first-run", &profile, "--window-size=900,700", &url]);
    let window = titled(desk.as_mut(), "page-ready");
    let began = Instant::now();
    let tree = desk.look(Some(window.id))?;
    println!("first look at a new Chromium: {} controls in {:?}", tree.elements.len(), began.elapsed());
    let find = |name: &str, role: Role| {
        tree.elements.iter().find(|e| e.name == name && e.role == role).cloned().ok_or_else(|| anyhow!("no {name}"))
    };
    let express = find("Express", Role::Check)?;
    assert_eq!(express.on, Some(true));
    assert!(express.within.iter().any(|w| w == "Delivery"), "{:?}", express.within);
    let (x, y) = express.rect.center();
    desk.act(&Act::Click { x, y, button: Button::Left, count: 1 })?;
    titled(desk.as_mut(), "express:false");
    let off = control(desk.as_mut(), window.id, "Express off", |e| e.name == "Express" && e.on == Some(false));
    desk.act(&Act::Press { element: off.id })?;
    titled(desk.as_mut(), "express:true");
    desk.act(&Act::Set { element: find("City", Role::Field)?.id, value: "Bergen".into() })?;
    titled(desk.as_mut(), "city:Bergen");
    desk.act(&Act::Press { element: find("Send order", Role::Button)?.id })?;
    titled(desk.as_mut(), "pressed");
    let level = find("Level", Role::Slider)?;
    let set = desk.act(&Act::Set { element: level.id, value: "80".into() });
    println!("set a page slider: {set:?}, title {:?}", titled(desk.as_mut(), "Chrom").title);
    drop(chrome);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
#[ignore = "needs a private desktop"]
fn wait_wakes_for_changes_and_sleeps_without_them() -> Result<()> {
    let mut desk = desk();
    let pane = Arc::new(Pane::new("waited", PANE, true, true)?);
    // What has already happened is taken first.
    while desk.wait(Duration::from_millis(500))? {}
    let t = Instant::now();
    assert!(!desk.wait(Duration::from_millis(400))?, "something kept changing");
    assert!(t.elapsed() >= Duration::from_millis(400));
    let later = pane.clone();
    let change = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        later.title("waited, renamed")
    });
    let t = Instant::now();
    assert!(desk.wait(Duration::from_secs(5))?);
    let woke = t.elapsed();
    change.join().expect("thread")?;
    assert!(woke >= Duration::from_millis(140) && woke < Duration::from_millis(600), "{woke:?}");
    while desk.wait(Duration::from_millis(300))? {}
    run("xdotool", &["mousemove", "900", "900"]);
    assert!(desk.wait(Duration::from_secs(2))?, "the person moved");
    Ok(())
}

#[test]
#[ignore = "needs a private desktop"]
fn our_input_is_not_the_persons_and_anyone_elses_is() -> Result<()> {
    let mut desk = desk();
    let pane = Pane::new("idle", PANE, false, false)?;
    pane.focus()?;
    // Another client's XTEST input, which is how a remote desktop types.
    run("xdotool", &["mousemove", "500", "500"]);
    std::thread::sleep(Duration::from_millis(100));
    assert!(desk.idle()? < Duration::from_millis(500), "{:?}", desk.idle()?);
    std::thread::sleep(Duration::from_millis(1200));
    for act in [
        Act::Move { x: 100, y: 100 },
        Act::Move { x: 100, y: 100 },
        Act::Move { x: 5000, y: -20 },
        Act::Click { x: 100, y: 100, button: Button::Right, count: 2 },
        Act::Drag { from: (60, 60), to: (200, 200), button: Button::Left },
        Act::Scroll { x: 120, y: 120, lines: -3, across: 3 },
        Act::Keys { chord: keys(&["ctrl", "a"]) },
        Act::Type { text: "Mine ✓ 你".into() },
        Act::Hold { chord: keys(&["shift"]) },
    ] {
        desk.act(&act)?;
    }
    // Long enough for a held key to repeat.
    std::thread::sleep(Duration::from_millis(900));
    desk.act(&Act::Release { chord: keys(&["shift"]) })?;
    std::thread::sleep(Duration::from_millis(100));
    assert!(desk.idle()? > Duration::from_millis(2000), "our own input counted: {:?}", desk.idle()?);
    run("xdotool", &["key", "a"]);
    std::thread::sleep(Duration::from_millis(100));
    assert!(desk.idle()? < Duration::from_millis(500), "{:?}", desk.idle()?);
    Ok(())
}

#[test]
#[ignore = "needs a private desktop"]
fn a_lost_watcher_is_replaced() -> Result<()> {
    private();
    let (x, n) = x11rb::connect(None)?;
    let root = x.setup().roots[n].root;
    // The invisible window by which a watcher is known.
    let doors = || -> Result<Vec<u32>> {
        let mut out = Vec::new();
        for w in x.query_tree(root)?.reply()?.children {
            let (at, about) = (x.get_geometry(w)?.reply(), x.get_window_attributes(w)?.reply());
            if let (Ok(g), Ok(a)) = (at, about) {
                if a.class == WindowClass::INPUT_ONLY && (g.x, g.y, g.width, g.height) == (-1, -1, 1, 1) {
                    out.push(w);
                }
            }
        }
        Ok(out)
    };
    let before = doors()?;
    let mut desk = desk();
    let door = *doors()?.iter().find(|w| !before.contains(w)).context("no watcher window")?;
    // Ends the watcher's connection and no other; the server stays up.
    x.kill_client(door)?.check()?;
    std::thread::sleep(Duration::from_millis(1200));
    assert!(desk.idle()? > Duration::from_millis(800));
    desk.act(&Act::Move { x: 300, y: 300 })?;
    run("xdotool", &["mousemove", "700", "700"]);
    std::thread::sleep(Duration::from_millis(100));
    assert!(desk.idle()? < Duration::from_millis(500), "the new watcher hears nothing: {:?}", desk.idle()?);
    Ok(())
}

#[test]
#[ignore = "needs a private desktop"]
fn idle_is_an_error_once_nothing_is_listening() -> Result<()> {
    private();
    let before = std::env::var("DISPLAY")?;
    let server = Run::new("Xvfb", &[":95", "-screen", "0", "320x240x24", "-nolisten", "tcp"]);
    std::env::set_var("DISPLAY", ":95");
    let mut opened = native();
    let end = Instant::now() + Duration::from_secs(5);
    while opened.is_err() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
        opened = native();
    }
    std::env::set_var("DISPLAY", before);
    let mut desk = opened?;
    assert!(desk.idle().is_ok());
    drop(server);
    std::thread::sleep(Duration::from_millis(300));
    let why = desk.idle().expect_err("idle with no listener").to_string();
    assert!(why.contains("can no longer be seen"), "{why}");
    assert!(desk.wait(Duration::from_secs(1)).is_err());
    Ok(())
}

#[test]
#[ignore = "needs a private desktop"]
fn a_wayland_session_is_refused_by_name() -> Result<()> {
    private();
    std::env::set_var("WAYLAND_DISPLAY", "wayland-test");
    let opened = native();
    std::env::remove_var("WAYLAND_DISPLAY");
    let mut desk = opened?;
    let click = Act::Click { x: 1, y: 1, button: Button::Left, count: 1 };
    let refused = [
        desk.act(&click).err(),
        desk.act(&Act::Keys { chord: keys(&["a"]) }).err(),
        desk.shot(None).err(),
        desk.read(None).err(),
        desk.idle().err(),
        desk.over(1, 1).err(),
        desk.pointer().err(),
    ];
    for why in refused {
        let why = why.expect("refused").to_string();
        assert!(why.contains("Wayland"), "{why}");
    }
    assert!(desk.windows().is_ok() && desk.screens().is_ok());
    Ok(())
}
