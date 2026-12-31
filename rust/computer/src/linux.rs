//! Linux: controls and text over AT-SPI2 (D-Bus), input over XTEST, windows
//! over EWMH, displays over RandR, pixels over MIT-SHM and DAMAGE, and words in them read
//! on this machine. Every connection is held open, and every change is told to
//! us by X and AT-SPI events.
//!
//! In a Wayland session XWayland shows this backend only X applications, and
//! neither the screen nor the person's input. So input, capture, `read`,
//! `over`, `pointer` and `idle` are refused there by name; controls, text,
//! `Set`, `Press` and menus, which travel over D-Bus, still work.

mod a11y;
mod capture;
mod desk;
#[cfg(test)]
mod fake;
mod input;
mod menu;
mod ocr;
mod page;
mod shells;
mod tree;
mod watch;

use crate::{Act, Element, Native, Rect, Role, Screen, Shot, Status, Tree, Window, Word};
use a11y::FOCUSED;
use a11y::{
    Bus, Node, ACCESSIBLE, ACTION, APPLICATION, COMPONENT, DIALOG, EDITABLE, FRAME, PASSWORD, SELECTION, SLIDER, SPIN,
    TABS, TEXT, VALUE, WINDOW,
};
use anyhow::{anyhow, bail, Context, Result};
use async_io::block_on;
use futures_util::future::join_all;
use menu::{Exports, Handle};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tree::Snapshot;
use watch::Ears;
use x11rb::connection::Connection as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::xproto::{
    self, AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, InputFocus,
    StackMode,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use zbus::zvariant::Value;

const DEPTH: usize = 40;

struct Atoms {
    stacking: u32,
    active: u32,
    name: u32,
    utf8: u32,
    pid: u32,
    check: u32,
    state: u32,
    maxh: u32,
    maxv: u32,
    full: u32,
    hidden: u32,
    change: u32,
    moveresize: u32,
    close: u32,
    protocols: u32,
    delete: u32,
    shadow: u32,
}

/// A window's controls as last read.
struct Cached {
    snapshot: Snapshot,
    tree: Tree,
    /// How many changes the application had told of when the read began, and
    /// when that was. `None` for one that is read afresh every time.
    mark: Option<(u64, Instant)>,
}

/// How long the terminals wait to be looked for, leaving the start to whatever
/// is being asked for.
const LATER: Duration = Duration::from_millis(500);
/// The toolkits that tell of their changes.
const TELLING: [&str; 4] = ["GTK", "gtk", "Qt", "Chromium"];
/// A read this soon after input may catch an application that has not yet taken
/// it in, so it is not kept.
const SETTLED: Duration = Duration::from_millis(500);
/// An application may tell of some changes and not others: nothing is served
/// from memory longer than this.
const KEPT: Duration = Duration::from_secs(10);

pub struct Linux {
    /// Opened by the first read of a control: input and capture work without it.
    bus: OnceLock<Bus>,
    session: OnceLock<zbus::Connection>,
    x: RustConnection,
    root: u32,
    size: (i32, i32),
    atoms: Atoms,
    handles: HashMap<u64, Handle>,
    /// The window each control was last read in.
    homes: HashMap<u64, u64>,
    ears: Ears,
    cache: HashMap<u64, Cached>,
    /// The windows as last listed, and the watcher's count then.
    listed: Option<(u64, Vec<Window>)>,
    /// Keycodes down until `Release`.
    held: Vec<u8>,
    /// Applications already told that an accessibility client is here.
    told: HashSet<String>,
    reader: Option<ocr::Reader>,
    /// What each window's status was last read from.
    pages: page::Pages,
    pixels: Option<capture::Capture>,
    wayland: bool,
}

impl Linux {
    pub fn new() -> Result<Self> {
        if std::env::var_os("DISPLAY").is_none() {
            bail!("no X display: input and capture need X11 or XWayland");
        }
        let (x, screen) = x11rb::connect(None).context("cannot reach the X display")?;
        let screen = &x.setup().roots[screen];
        let (root, size) = (screen.root, (i32::from(screen.width_in_pixels), i32::from(screen.height_in_pixels)));
        x.xtest_get_version(2, 2)?.reply().context("the X server has no XTEST extension")?;
        let atom = |n: &str| -> Result<u32> { Ok(x.intern_atom(false, n.as_bytes())?.reply()?.atom) };
        let atoms = Atoms {
            stacking: atom("_NET_CLIENT_LIST_STACKING")?,
            active: atom("_NET_ACTIVE_WINDOW")?,
            name: atom("_NET_WM_NAME")?,
            utf8: atom("UTF8_STRING")?,
            pid: atom("_NET_WM_PID")?,
            check: atom("_NET_SUPPORTING_WM_CHECK")?,
            state: atom("_NET_WM_STATE")?,
            maxh: atom("_NET_WM_STATE_MAXIMIZED_HORZ")?,
            maxv: atom("_NET_WM_STATE_MAXIMIZED_VERT")?,
            full: atom("_NET_WM_STATE_FULLSCREEN")?,
            hidden: atom("_NET_WM_STATE_HIDDEN")?,
            shadow: atom("_GTK_FRAME_EXTENTS")?,
            change: atom("WM_CHANGE_STATE")?,
            moveresize: atom("_NET_MOVERESIZE_WINDOW")?,
            close: atom("_NET_CLOSE_WINDOW")?,
            protocols: atom("WM_PROTOCOLS")?,
            delete: atom("WM_DELETE_WINDOW")?,
        };
        let desk = Self {
            bus: OnceLock::new(),
            session: OnceLock::new(),
            x,
            root,
            size,
            atoms,
            handles: HashMap::new(),
            homes: HashMap::new(),
            ears: Ears::open()?,
            cache: HashMap::new(),
            listed: None,
            held: Vec::new(),
            told: HashSet::new(),
            reader: None,
            pages: page::Pages::default(),
            pixels: None,
            wayland: std::env::var_os("WAYLAND_DISPLAY").is_some(),
        };
        desk.warm();
        Ok(desk)
    }

    /// Connects to accessibility now and finds the terminals a moment later, so
    /// no request pays for either and the first read is not held up by it. Without an accessibility bus it connects when
    /// one is first needed.
    fn warm(&self) {
        let _ = block_on(async {
            let bus = self.bus().await?;
            let apps = bus.apps().await?;
            let (watch, known, all) = (self.ears.watch.clone(), bus.clone(), apps.clone());
            let later = async move {
                async_io::Timer::after(LATER).await;
                watch.shells.list(&known, &all, watch.deaf(), false);
            };
            bus.0.executor().spawn(later, "warm").detach();
            // Chromium builds its pages' trees once asked, so ask now: the
            // first look then finds them built.
            for app in apps {
                let (bus, executor) = (bus.clone(), bus.0.executor().clone());
                executor.spawn(async move { announce(&bus, &app).await }, "announce").detach();
            }
            anyhow::Ok(())
        });
    }

    /// Refused where X is only a guest of the compositor.
    fn seat(&self, what: &str) -> Result<()> {
        if self.wayland {
            bail!("{what} is not supported in a Wayland session: an X client sees neither its screen nor its input");
        }
        Ok(())
    }

    fn node(&self, id: u64) -> Result<Node> {
        match self.handles.get(&id) {
            Some(Handle::Node(n, _)) => Ok(n.clone()),
            Some(_) => bail!("a menu command can only be pressed"),
            None => bail!("that control is not known; look again"),
        }
    }

    async fn bus(&self) -> Result<&Bus> {
        if let Some(bus) = self.bus.get() {
            return Ok(bus);
        }
        let bus = Bus::open().await.context("the accessibility bus is not running")?;
        if self.ears.watch.clone().hear(&bus).await.is_err() {
            // Without events nothing is served from memory.
            self.ears.watch.deafen();
        }
        Ok(self.bus.get_or_init(|| bus))
    }

    async fn session(&self) -> Result<&zbus::Connection> {
        if let Some(session) = self.session.get() {
            return Ok(session);
        }
        let session = zbus::Connection::session().await.context("the session bus is not running")?;
        Ok(self.session.get_or_init(|| session))
    }

    pub(super) fn words(&self, window: u32, atom: u32) -> Vec<u32> {
        self.x
            .get_property(false, window, atom, AtomEnum::ANY, 0, 4096)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(Iterator::collect))
            .unwrap_or_default()
    }

    fn title(&self, window: u32) -> String {
        let read = |atom: u32, kind: u32| -> Option<String> {
            let r = self.x.get_property(false, window, atom, kind, 0, 1024).ok()?.reply().ok()?;
            (!r.value.is_empty()).then(|| String::from_utf8_lossy(&r.value).into_owned())
        };
        read(self.atoms.name, self.atoms.utf8)
            .or_else(|| read(AtomEnum::WM_NAME.into(), AtomEnum::ANY.into()))
            .unwrap_or_default()
    }

    pub(super) fn describe(&self, window: u32, active: u32) -> Option<Window> {
        let g = self.x.get_geometry(window).ok()?.reply().ok()?;
        let at = self.x.translate_coordinates(window, self.root, 0, 0).ok()?.reply().ok()?;
        let class =
            self.x.get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256).ok()?.reply().ok()?;
        let app = class.value.split(|b| *b == 0).rfind(|s| !s.is_empty()).unwrap_or_default();
        let mut rect = Rect { x: at.dst_x.into(), y: at.dst_y.into(), w: g.width.into(), h: g.height.into() };
        // A window that draws its own shadow is that much larger than it looks.
        if let [left, right, top, bottom] = self.words(window, self.atoms.shadow)[..] {
            let side = |v: u32| i32::try_from(v).unwrap_or(0);
            rect.x += side(left);
            rect.y += side(top);
            rect.w -= side(left) + side(right);
            rect.h -= side(top) + side(bottom);
        }
        Some(Window {
            id: u64::from(window),
            pid: self.words(window, self.atoms.pid).first().copied().unwrap_or(0),
            app: String::from_utf8_lossy(app).into_owned(),
            title: self.title(window),
            rect,
            focused: window == active,
        })
    }

    /// A window manager answers `_NET_ACTIVE_WINDOW`; without one the X focus does.
    pub(super) fn managed(&self) -> bool {
        !self.words(self.root, self.atoms.check).is_empty()
    }

    fn active(&self) -> u32 {
        if self.managed() {
            return self.words(self.root, self.atoms.active).first().copied().unwrap_or(0);
        }
        self.x.get_input_focus().ok().and_then(|c| c.reply().ok()).map_or(0, |r| r.focus)
    }

    fn focus(&self, window: u32) -> Result<()> {
        if self.active() == window {
            return Ok(());
        }
        if self.managed() {
            // Source 2: a person's tool asks, so focus stealing prevention lets it pass.
            let ask = ClientMessageEvent::new(32, window, self.atoms.active, [2, 0, 0, 0, 0]);
            let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
            self.x.send_event(false, self.root, mask, ask)?.check()?;
        } else {
            self.x.configure_window(window, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?.check()?;
            self.x.set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)?.check()?;
        }
        self.ears
            .watch
            .until(Duration::from_millis(800), || self.active() == window)
            .then_some(())
            .ok_or_else(|| anyhow!("the window did not take the keyboard"))
    }

    /// The window meant: the one named, else the one with the keyboard.
    fn pick(&mut self, window: Option<u64>) -> Result<Window> {
        let mut all = self.windows()?;
        let at = match window {
            Some(id) => all.iter().position(|w| w.id == id).ok_or_else(|| anyhow!("that window is gone"))?,
            None => all.iter().position(|w| w.focused).unwrap_or(0),
        };
        if at >= all.len() {
            bail!("no window is open");
        }
        Ok(all.swap_remove(at))
    }

    /// A window's frame in its application's tree.
    async fn frame(&mut self, window: &Window) -> Result<Node> {
        let bus = self.bus().await?.clone();
        let apps = bus.apps().await?;
        let pids = join_all(apps.iter().map(|a| bus.pid(&a.bus))).await;
        let own: Vec<Node> =
            apps.into_iter().zip(pids).filter(|(_, p)| *p == window.pid && *p != 0).map(|(a, _)| a).collect();
        for app in &own {
            self.tell(&bus, app).await;
        }
        let listed = join_all(own.iter().map(|app| bus.children(app))).await;
        let listed: Vec<Node> = listed.into_iter().flat_map(Result::unwrap_or_default).collect();
        let read = join_all(listed.iter().map(|f| bus.element(f, window.id, window.pid))).await;
        let mut frames: Vec<(Node, Element)> =
            listed.into_iter().zip(read).filter_map(|(f, r)| r.ok().map(|r| (f, r.2))).collect();
        if frames.is_empty() {
            bail!("{} describes no controls to accessibility", window.app);
        }
        let best = frames
            .iter()
            .position(|(_, e)| e.name == window.title && near(e.rect, window.rect))
            .or_else(|| frames.iter().position(|(_, e)| e.name == window.title))
            .or_else(|| frames.iter().position(|(_, e)| near(e.rect, window.rect)))
            .unwrap_or(0);
        Ok(frames.swap_remove(best).0)
    }

    /// Chromium, and so every Electron application, builds no tree for its
    /// pages until a client asks a window for its attributes, as a screen
    /// reader does. Asked once, then its tree is waited for.
    async fn tell(&mut self, bus: &Bus, app: &Node) {
        if !self.told.insert(app.bus.clone()) {
            return;
        }
        let toolkit: String = bus.read(app, APPLICATION, "ToolkitName").await.unwrap_or_default();
        if TELLING.contains(&toolkit.as_str()) {
            self.ears.watch.trust(&app.bus);
        }
        // Waited for only while there is nothing under a window yet.
        if announce(bus, app).await {
            self.ears.watch.settle(&app.bus, Duration::from_millis(200), Duration::from_millis(1500));
        }
    }

    fn reach(&mut self, id: u64) -> Result<()> {
        let node = self.node(id)?;
        let bus = block_on(self.bus())?.clone();
        let (pid, title) = block_on(async {
            // Every notebook on the way up shows the page this control is on.
            let (mut at, mut title) = (node.clone(), String::new());
            for _ in 0..DEPTH {
                let Ok(up) = bus.parent(&at).await else { break };
                match bus.role(&up).await {
                    Ok(TABS) => {
                        let index: i32 = bus.call(&at, ACCESSIBLE, "GetIndexInParent", &()).await?;
                        let _: bool = bus.call(&up, SELECTION, "SelectChild", &(index,)).await?;
                    }
                    // The outermost names the X window; GTK 4 calls some dialogs.
                    Ok(FRAME | DIALOG | WINDOW) => {
                        title = bus.read(&up, ACCESSIBLE, "Name").await.unwrap_or_default();
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
                at = up;
            }
            Ok::<_, anyhow::Error>((bus.pid(&node.bus).await, title))
        })?;
        // The frame's name may have changed with its page, so read it after the switch.
        let place = block_on(bus.element(&node, 0, pid))?.2.rect;
        let (cx, cy) = place.center();
        let own: Vec<Window> = self.windows()?.into_iter().filter(|w| w.pid == pid || w.pid == 0).collect();
        let window = own
            .iter()
            .find(|w| w.title == title && w.rect.holds(cx, cy))
            .or_else(|| own.iter().find(|w| w.title == title))
            .or_else(|| own.iter().find(|w| w.rect.holds(cx, cy)))
            .ok_or_else(|| anyhow!("no window shows that control"))?;
        self.focus(window.id as u32)?;
        let _: Result<bool> = block_on(bus.call(&node, COMPONENT, "GrabFocus", &()));
        self.ears
            .watch
            .until(Duration::from_millis(800), || block_on(bus.state(&node)).is_ok_and(|s| s.has(FOCUSED)))
            .then_some(())
            .ok_or_else(|| anyhow!("that control did not take the keyboard"))
    }

    fn press(&mut self, id: u64) -> Result<()> {
        if let Some(command @ (Handle::Item { .. } | Handle::Action { .. })) = self.handles.get(&id) {
            return block_on(async { menu::press(self.session().await?, command).await });
        }
        let node = self.node(id)?;
        let bus = block_on(self.bus())?.clone();
        let (_, _, e) = block_on(bus.element(&node, 0, 0)).context("that control is gone")?;
        if !e.enabled {
            bail!("{:?} is disabled", e.name);
        }
        if block_on(invoke(&bus, &node))? {
            return Ok(());
        }
        if !e.showing {
            bail!("{:?} is not on the screen", e.name);
        }
        self.seat("clicking")?;
        let offset = match self.handles.get(&id) {
            Some(Handle::Node(_, offset)) => *offset,
            _ => (0, 0),
        };
        let held = self.homes.get(&id).copied();
        let windows = self.windows()?;
        let window = windows.iter().find(|w| Some(w.id) == held);
        let (x, y) = window
            .and_then(|w| tree::aim(e.rect, offset, w.rect))
            .with_context(|| format!("{:?} is not where its window is; it was not clicked", e.name))?;
        self.click(x, y, crate::Button::Left, 1)
    }

    fn set(&mut self, id: u64, value: &str) -> Result<()> {
        let node = self.node(id)?;
        let bus = block_on(self.bus())?.clone();
        let (role, _, e) = block_on(bus.element(&node, 0, 0)).context("that control is gone")?;
        if !e.enabled {
            bail!("{:?} is disabled", e.name);
        }
        let interfaces: Vec<String> = block_on(bus.call(&node, ACCESSIBLE, "GetInterfaces", &()))?;
        let has = |name: &str| interfaces.iter().any(|i| i == name);
        if matches!(role, SLIDER | SPIN) && has(VALUE) {
            let want: f64 = value.trim().parse().map_err(|_| anyhow!("{value:?} is not a number"))?;
            return block_on(async {
                let low: f64 = bus.read(&node, VALUE, "MinimumValue").await?;
                let high: f64 = bus.read(&node, VALUE, "MaximumValue").await?;
                if !(low..=high).contains(&want) {
                    bail!("{:?} takes a number from {low} to {high}", e.name);
                }
                bus.write(&node, VALUE, "CurrentValue", Value::from(want)).await?;
                let now: f64 = bus.read(&node, VALUE, "CurrentValue").await?;
                let step: f64 = bus.read(&node, VALUE, "MinimumIncrement").await.unwrap_or(0.0);
                if (now - want).abs() > step.max(1e-6) {
                    bail!("{:?} did not take {want}: it says {now}", e.name);
                }
                Ok(())
            });
        }
        if e.role != Role::Field && !has(EDITABLE) {
            bail!("{:?} has no text or number to set", e.name);
        }
        // A password is checked by its length, never read back.
        let holds = || {
            block_on(async {
                if e.secret {
                    let n: i32 = bus.read(&node, TEXT, "CharacterCount").await?;
                    return anyhow::Ok(usize::try_from(n).ok() == Some(value.chars().count()));
                }
                Ok(bus.string(&node, usize::MAX).await? == value)
            })
            .unwrap_or(false)
        };
        let done: Result<bool> = block_on(bus.call(&node, EDITABLE, "SetTextContents", &(value,)));
        if matches!(done, Ok(true)) && self.ears.watch.until(Duration::from_millis(300), holds) {
            return Ok(());
        }
        // Some toolkits offer no way in but the keyboard.
        self.seat("typing")?;
        self.reach(id)?;
        self.chord(&["ctrl".into(), "a".into()])?;
        if value.is_empty() {
            self.chord(&["delete".into()])?;
        } else {
            self.kind(value)?;
        }
        self.ears
            .watch
            .until(Duration::from_millis(800), holds)
            .then_some(())
            .ok_or_else(|| anyhow!("{:?} did not take that text", e.name))
    }

    fn exports(&mut self, window: u32) -> Exports {
        let named = |name: &str| self.property(window, name);
        let bar = named("_KDE_NET_WM_APPMENU_SERVICE_NAME").zip(named("_KDE_NET_WM_APPMENU_OBJECT_PATH"));
        let gtk = named("_GTK_UNIQUE_BUS_NAME")
            .zip(named("_GTK_MENUBAR_OBJECT_PATH").or_else(|| named("_GTK_APP_MENU_OBJECT_PATH")))
            .map(|(bus, bar)| {
                let app = named("_GTK_APPLICATION_OBJECT_PATH").unwrap_or_default();
                let own = named("_GTK_WINDOW_OBJECT_PATH").unwrap_or_default();
                [bus, bar, app, own]
            });
        Exports { bar, gtk }
    }

    fn keep(&mut self, found: impl IntoIterator<Item = (Handle, u64)>) {
        for (handle, id) in found {
            self.handles.insert(id, handle);
        }
    }

    /// Time since the last input of any kind, where the server can say.
    fn quiet(&self) -> Option<Duration> {
        let info = self.x.screensaver_query_info(self.root).ok()?.reply().ok()?;
        Some(Duration::from_millis(info.ms_since_user_input.into()))
    }

    /// The tree a snapshot shows now, kept for the next read.
    fn serve(&mut self, window: Window, mut kept: Cached) -> Tree {
        let shown = kept.snapshot.elements();
        for (node, e) in &shown {
            self.handles.insert(e.id, Handle::Node((*node).clone(), kept.snapshot.offset));
            self.homes.insert(e.id, window.id);
        }
        kept.tree = Tree { window, elements: shown.into_iter().map(|(_, e)| e).collect() };
        let tree = kept.tree.clone();
        self.cache.insert(tree.window.id, kept);
        tree
    }

    /// The connection pictures are taken on, opened at the first one.
    fn pixels(&mut self) -> Result<&mut capture::Capture> {
        if self.pixels.is_none() {
            self.pixels = Some(capture::Capture::open()?);
        }
        self.pixels.as_mut().context("no picture connection")
    }

    /// The part of the screen meant.
    fn area(&mut self, rect: Option<Rect>) -> Result<Rect> {
        let (sw, sh) = self.screen()?;
        let r = rect.unwrap_or(Rect { x: 0, y: 0, w: sw, h: sh });
        let (x, y) = (r.x.clamp(0, sw), r.y.clamp(0, sh));
        let (w, h) = (r.x.saturating_add(r.w).clamp(0, sw) - x, r.y.saturating_add(r.h).clamp(0, sh) - y);
        if w <= 0 || h <= 0 {
            bail!("that area is off the screen");
        }
        Ok(Rect { x, y, w, h })
    }

    /// One act, with what was read before already forgotten.
    fn perform(&mut self, act: &Act) -> Result<()> {
        match act {
            Act::Press { element } => self.press(*element),
            Act::Reach { element } => self.reach(*element),
            Act::Set { element, value } => self.set(*element, value),
            Act::Click { x, y, button, count } => self.click(*x, *y, *button, *count),
            Act::Move { x, y } => self.point(*x, *y),
            Act::Drag { from, to, button } => self.drag(*from, *to, *button),
            Act::Scroll { x, y, lines, across } => self.scroll(*x, *y, *lines, *across),
            Act::Type { text } => self.kind(text),
            Act::Keys { chord } => self.chord(chord),
            Act::Hold { chord } => self.hold(chord),
            Act::Release { chord } => self.release(chord),
            Act::Focus { window } => self.focus(u32::try_from(*window).context("no such window")?),
            Act::Shape { window, shape } => self.shape(*window, *shape),
            Act::Place { window, rect } => self.place(*window, *rect),
            Act::Close { window } => self.close(*window),
            Act::Open { target } => input::open(target),
        }
    }
}

impl Drop for Linux {
    fn drop(&mut self) {
        // No key outlives its holder.
        let _ = self.drop_keys();
        self.ears.close(&self.x);
    }
}

impl Native for Linux {
    fn windows(&mut self) -> Result<Vec<Window>> {
        // Served from memory until X says a window changed. Without a window
        // manager not every change is told, so it is asked each time.
        let mark = self.ears.watch.windows();
        if let Some((at, list)) = &self.listed {
            if mark == Some(*at) {
                return Ok(list.clone());
            }
        }
        let managed = self.managed();
        let active = self.active();
        let mut ids = self.words(self.root, self.atoms.stacking);
        if ids.is_empty() {
            let tree = self.x.query_tree(self.root)?.reply()?;
            ids = tree
                .children
                .into_iter()
                .filter(|w| {
                    self.x
                        .get_window_attributes(*w)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .is_some_and(|a| a.map_state == xproto::MapState::VIEWABLE && !a.override_redirect)
                })
                .collect();
        }
        // Front first; a minimized one keeps its place in the stack, and is behind.
        let (away, shown): (Vec<u32>, Vec<u32>) =
            ids.into_iter().rev().partition(|w| self.states(*w).contains(&self.atoms.hidden));
        let list: Vec<Window> = shown.into_iter().chain(away).filter_map(|w| self.describe(w, active)).collect();
        self.listed = mark.filter(|_| managed).map(|at| (at, list.clone()));
        Ok(list)
    }

    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        let window = self.pick(window)?;
        if let Some(mut kept) = self.cache.remove(&window.id) {
            let bus = kept.snapshot.top.bus.clone();
            let (old, size) = (kept.tree.window.rect, (window.rect.w, window.rect.h));
            // Asked of the server, so input by any program or the person counts
            // the moment it happens, whoever is reading.
            let quiet = self.quiet();
            let heard = self.ears.watch.mark(&bus);
            let still = kept.mark.filter(|(_, at)| {
                size == (old.w, old.h) && at.elapsed() < KEPT && quiet.is_some_and(|q| q > at.elapsed())
            });
            let changes = still.and_then(|(was, _)| self.ears.watch.since(&bus, was));
            if let Some(changes) = changes {
                if changes.is_empty() && kept.tree.window == window {
                    let tree = kept.tree.clone();
                    self.cache.insert(window.id, kept);
                    return Ok(tree);
                }
                let bus = block_on(self.bus())?;
                kept.snapshot.shift(old, window.rect);
                block_on(kept.snapshot.update(bus, changes));
                kept.mark = heard.zip(still).map(|(count, (_, at))| (count, at));
                return Ok(self.serve(window, kept));
            }
        }
        let settled = self.quiet().is_some_and(|q| q >= SETTLED);
        let (snapshot, mark) = block_on(async {
            let top = self.frame(&window).await?;
            // Taken before the walk: what changes during it is read again.
            let mark = self.ears.watch.mark(&top.bus).filter(|_| settled).map(|count| (count, Instant::now()));
            let bus = self.bus().await?;
            anyhow::Ok((Snapshot::read(bus, top, &window).await, mark))
        })?;
        let tree = Tree { window: window.clone(), elements: Vec::new() };
        Ok(self.serve(window, Cached { snapshot, tree, mark }))
    }

    fn terminals(&mut self) -> Result<Vec<Element>> {
        let bus = block_on(self.bus())?.clone();
        let apps = block_on(bus.apps())?;
        let found = self.ears.watch.shells.list(&bus, &apps, self.ears.watch.deaf(), true);
        let windows = self.windows()?;
        let mut out = Vec::with_capacity(found.len());
        for shell in found {
            let mut element = shell.element;
            element.window = belongs(&shell.frame_element, &windows);
            let place = windows.iter().find(|w| w.id == element.window);
            let offset = place.map_or((0, 0), |w| tree::origin(shell.frame_element.rect, w.rect));
            element.rect.x += offset.0;
            element.rect.y += offset.1;
            self.handles.insert(element.id, Handle::Node(shell.node, offset));
            self.homes.insert(element.id, element.window);
            out.push(element);
        }
        out.sort_by_key(|e| e.id);
        Ok(out)
    }

    fn text(&mut self, element: u64, tail: usize) -> Result<String> {
        let node = self.node(element)?;
        block_on(async {
            let bus = self.bus().await?;
            if bus.role(&node).await.context("that control is gone")? == PASSWORD {
                bail!("a password field is never read");
            }
            bus.string(&node, tail).await
        })
    }

    fn act(&mut self, act: &Act) -> Result<()> {
        if matches!(act, Act::Click { .. } | Act::Move { .. } | Act::Drag { .. } | Act::Scroll { .. }) {
            self.seat("the pointer")?;
        }
        if matches!(act, Act::Type { .. } | Act::Keys { .. } | Act::Hold { .. }) {
            self.seat("the keyboard")?;
        }
        // The control acted on, as last read, to find it again if it was made anew.
        let held = match act {
            Act::Press { element } | Act::Reach { element } | Act::Set { element, .. } => Some(*element),
            _ => None,
        };
        let was = held.and_then(|id| {
            let read = self.cache.values().flat_map(|c| &c.tree.elements);
            read.filter(|e| e.id == id).map(|e| (id, e.clone())).next()
        });
        // Whatever it does, what was read before may no longer hold.
        self.cache.clear();
        self.listed = None;
        let done = self.perform(act);
        let (Err(_), Some((id, was))) = (&done, was) else { return done };
        let gone = self.node(id).and_then(|n| block_on(async { self.bus().await?.element(&n, 0, 0).await }));
        if gone.is_ok() {
            return done;
        }
        // Once: the window is read again, and the one control like it used.
        let tree = self.look(Some(was.window))?;
        let alike = |e: &&Element| (e.role, &e.name, &e.within) == (was.role, &was.name, &was.within);
        let mut same = tree.elements.iter().filter(alike);
        let (Some(new), None) = (same.next(), same.next()) else { return done };
        let mut again = act.clone();
        if let Act::Press { element } | Act::Reach { element } | Act::Set { element, .. } = &mut again {
            *element = new.id;
        }
        self.cache.clear();
        self.perform(&again)
    }

    fn menu(&mut self, window: Option<u64>) -> Result<Vec<Element>> {
        let window = self.pick(window)?;
        let id = u32::try_from(window.id).context("no such window")?;
        let mut exports = self.exports(id);
        let found = block_on(async {
            let exported = match self.session().await {
                Ok(session) => {
                    if exports.bar.is_none() {
                        exports.bar = menu::registered(session, id).await;
                    }
                    menu::exported(session, &exports, window.id, window.pid).await
                }
                Err(e) => Err(e),
            };
            if exported.as_ref().is_ok_and(|m| !m.is_empty()) {
                return exported;
            }
            let walked = async {
                let top = self.frame(&window).await?;
                let bus = self.bus().await?;
                let items = bus.items(&top.bus).await;
                let found = bus.walk(top, Vec::new(), 0, window.id, window.pid, true, &items).await;
                // Menu items, check menu items and radio menu items.
                let commands =
                    found.into_iter().filter(|f| matches!(f.role, 8 | 35 | 45) && !f.element.name.is_empty());
                anyhow::Ok(commands.map(|f| (Handle::Node(f.node, (0, 0)), f.element)).collect::<Vec<_>>())
            }
            .await;
            match (walked, exported) {
                (Ok(found), _) if !found.is_empty() => Ok(found),
                (_, Err(why)) => Err(why),
                (walked, _) => walked,
            }
        })?;
        self.homes.extend(found.iter().map(|(_, e)| (e.id, e.window)));
        self.keep(found.iter().map(|(h, e)| (h.clone(), e.id)));
        Ok(found.into_iter().map(|(_, e)| e).collect())
    }

    fn status(&mut self, window: u64) -> Result<Status> {
        // The window as last read says where to ask; it is read if it never was.
        if !self.cache.contains_key(&window) {
            self.look(Some(window))?;
        }
        let Some(kept) = self.cache.get(&window) else { return Ok(Status::default()) };
        let bus = block_on(self.bus())?.clone();
        Ok(block_on(self.pages.status(&bus, &kept.snapshot, window)))
    }

    fn help(&mut self, element: u64) -> Result<String> {
        if let Some(Handle::Item { .. } | Handle::Action { .. }) = self.handles.get(&element) {
            return Ok(String::new());
        }
        let node = self.node(element)?;
        let bus = block_on(self.bus())?.clone();
        block_on(bus.read::<String>(&node, ACCESSIBLE, "Description")).context("that control is gone")
    }

    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        self.seat("capture")?;
        let area = self.area(rect)?;
        self.pixels()?.shot(area)
    }

    fn read(&mut self, rect: Option<Rect>) -> Result<Vec<Word>> {
        let area = self.area(rect)?;
        let shot = self.shot(Some(area))?;
        let reader = match self.reader.take() {
            Some(reader) => reader,
            None => ocr::Reader::open()?,
        };
        let mut words = self.reader.insert(reader).read(area, shot)?;
        for word in &mut words {
            word.rect.x += area.x;
            word.rect.y += area.y;
        }
        Ok(words)
    }

    fn screen(&mut self) -> Result<(i32, i32)> {
        let g = self.x.get_geometry(self.root)?.reply()?;
        self.size = (i32::from(g.width), i32::from(g.height));
        Ok(self.size)
    }

    fn screens(&mut self) -> Result<Vec<Screen>> {
        self.displays()
    }

    fn over(&mut self, x: i32, y: i32) -> Result<Option<u64>> {
        self.seat("finding the window under a point")?;
        self.front(x, y)
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        self.seat("the pointer")?;
        self.at()
    }

    fn idle(&mut self) -> Result<Duration> {
        self.seat("telling how long the person has been idle")?;
        self.ears.watch.idle()
    }

    fn damage(&mut self, within: Duration) -> Result<Vec<Rect>> {
        self.seat("capture")?;
        self.pixels()?.damage(within)
    }

    fn wait(&mut self, within: Duration) -> Result<bool> {
        // Controls and text are heard over the accessibility bus; without one
        // windows and input are still watched.
        let _ = block_on(self.bus());
        self.ears.watch.wait(within)
    }
}

/// Asks a Chromium application's windows for their attributes. Whether it has
/// yet to build what is in them.
async fn announce(bus: &Bus, app: &Node) -> bool {
    let toolkit: Result<String> = bus.read(app, APPLICATION, "ToolkitName").await;
    if !toolkit.is_ok_and(|t| t == "Chromium") {
        return false;
    }
    let mut built = false;
    for frame in bus.children(app).await.unwrap_or_default() {
        for child in bus.children(&frame).await.unwrap_or_default() {
            built |= bus.children(&child).await.is_ok_and(|c| !c.is_empty());
        }
        let _: Result<HashMap<String, String>> = bus.call(&frame, ACCESSIBLE, "GetAttributes", &()).await;
    }
    !built
}

/// The one X window a frame is drawn in, or 0 when several fit equally.
fn belongs(frame: &Element, windows: &[Window]) -> u64 {
    let one = |fit: &dyn Fn(&Window) -> bool| {
        let mut fits = windows.iter().filter(|w| w.pid == frame.pid && fit(w));
        fits.next().filter(|_| fits.next().is_none()).map(|w| w.id)
    };
    one(&|w| w.title == frame.name).or_else(|| one(&|w| w.title == frame.name && near(w.rect, frame.rect))).unwrap_or(0)
}

fn near(a: Rect, b: Rect) -> bool {
    // Client-side shadows put the two up to this far apart.
    [(a.x, b.x), (a.y, b.y), (a.w, b.w), (a.h, b.h)].iter().all(|(p, q)| (p - q).abs() <= 80)
}

/// Presses a control by its own action. False when it has none or refused, so
/// a click may stand in. A call that got no reply may have been delivered.
async fn invoke(bus: &Bus, node: &Node) -> Result<bool> {
    let count = bus.read::<i32>(node, ACTION, "NActions").await;
    if !count.is_ok_and(|n| n >= 1) {
        return Ok(false);
    }
    match bus.call::<_, bool>(node, ACTION, "DoAction", &(0i32,)).await {
        Ok(done) => Ok(done),
        Err(e) if matches!(e.downcast_ref(), Some(zbus::Error::MethodError(..))) => Ok(false),
        Err(e) => Err(e.context(crate::Unsure)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_command_that_gets_no_reply_is_unsure() {
        block_on(async {
            let (app, bus, _log) = fake::app(&fake::window(), fake::Cache::Absent, false).await;
            app.object_server().at("/save", fake::Mute).await.unwrap();
            let Node { bus: name, path } = fake::node("/save");
            let command = Handle::Action { bus: name, path, name: "delete".into(), target: None };
            let lost = menu::press(&bus.0, &command).await.unwrap_err();
            assert!(lost.is::<crate::Unsure>());
        });
    }

    #[test]
    fn an_action_that_gets_no_reply_is_not_made_up_for_by_a_click() {
        block_on(async {
            let (app, bus, _log) = fake::app(&fake::window(), fake::Cache::Absent, false).await;
            app.object_server().at("/open", fake::Silent).await.unwrap();
            let lost = invoke(&bus, &fake::node("/open")).await.unwrap_err();
            assert!(lost.is::<crate::Unsure>());
            assert!(!invoke(&bus, &fake::node("/save")).await.unwrap());
        });
    }

    #[test]
    fn a_frame_two_windows_fit_belongs_to_neither() {
        let at = |x| Rect { x, y: 0, w: 800, h: 600 };
        let win = |id, title: &str, x| Window {
            id,
            pid: 7,
            app: "t".into(),
            title: title.into(),
            rect: at(x),
            focused: false,
        };
        let frame = Element {
            id: 1,
            role: Role::Other,
            name: "zsh".into(),
            value: None,
            rect: at(10),
            window: 0,
            pid: 7,
            enabled: true,
            focused: false,
            showing: true,
            secret: false,
            on: None,
            within: Vec::new(),
        };
        assert_eq!(belongs(&frame, &[win(1, "zsh", 0), win(2, "vim", 0)]), 1);
        assert_eq!(belongs(&frame, &[win(1, "zsh", 0), win(2, "zsh", 900)]), 1);
        assert_eq!(belongs(&frame, &[win(1, "zsh", 0), win(2, "zsh", 20)]), 0);
        assert_eq!(belongs(&frame, &[win(1, "vim", 0)]), 0);
    }
}
