//! Linux: controls and text over AT-SPI2 (D-Bus), input over XTEST, windows
//! over EWMH, pixels over GetImage. Every connection is held open.

use crate::{Act, Button, Element, Native, Rect, Role, Shot, Tree, Window};
use anyhow::{anyhow, bail, Context, Result};
use async_io::block_on;
use futures_util::future::{join, join3, join4, join_all};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use x11rb::connection::Connection as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, ImageFormat, InputFocus,
    StackMode,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use zbus::zvariant::{DynamicType, OwnedObjectPath};

const NODES: usize = 4000;
const DEPTH: usize = 40;
const WAIT: Duration = Duration::from_millis(1500);
/// Ids stay inside 53 bits so a JSON client reads them exactly.
const ID: u64 = (1 << 53) - 1;

const PRESS: u8 = 2;
const RELEASE: u8 = 3;
const DOWN: u8 = 4;
const UP: u8 = 5;
const MOTION: u8 = 6;

/// An accessible object: its owner on the bus and its path there.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Node {
    bus: String,
    path: String,
}

impl Node {
    fn id(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.hash(&mut h);
        h.finish() & ID
    }
}

struct Atoms {
    stacking: u32,
    active: u32,
    name: u32,
    utf8: u32,
    pid: u32,
    check: u32,
}

/// The core keyboard map, and the keycodes nothing uses.
struct Keys {
    per: usize,
    map: HashMap<u32, (u8, bool)>,
    spare: Vec<u8>,
}

pub struct Linux {
    /// Opened by the first read of a control: input and capture work without it.
    bus: OnceLock<zbus::Connection>,
    x: RustConnection,
    root: u32,
    atoms: Atoms,
    nodes: HashMap<u64, Node>,
    /// Terminals found by the last full walk, each with its frame, by application.
    shells: HashMap<String, Vec<(Node, Node)>>,
    walked: Option<Instant>,
    started: Instant,
    /// Milliseconds after `started` of the person's last input.
    person: Arc<AtomicU64>,
}

impl Linux {
    pub fn new() -> Result<Self> {
        if std::env::var_os("DISPLAY").is_none() {
            bail!("no X display: input and capture need X11 or XWayland");
        }
        let (x, screen) = x11rb::connect(None).context("cannot reach the X display")?;
        let screen = &x.setup().roots[screen];
        let root = screen.root;
        x.xtest_get_version(2, 2)?.reply().context("the X server has no XTEST extension")?;
        let atom = |n: &str| -> Result<u32> { Ok(x.intern_atom(false, n.as_bytes())?.reply()?.atom) };
        let atoms = Atoms {
            stacking: atom("_NET_CLIENT_LIST_STACKING")?,
            active: atom("_NET_ACTIVE_WINDOW")?,
            name: atom("_NET_WM_NAME")?,
            utf8: atom("UTF8_STRING")?,
            pid: atom("_NET_WM_PID")?,
            check: atom("_NET_SUPPORTING_WM_CHECK")?,
        };
        let started = Instant::now();
        let quiet = x
            .screensaver_query_info(root)
            .ok()
            .and_then(|c| c.reply().ok())
            .map_or(0, |r| u64::from(r.ms_since_user_input));
        // Offset so that "now minus person" is right from the first call.
        let started = started.checked_sub(Duration::from_millis(quiet)).unwrap_or(started);
        let person = Arc::new(AtomicU64::new(0));
        listen(person.clone(), started)?;
        Ok(Self { bus: OnceLock::new(), x, root, atoms, nodes: HashMap::new(), shells: HashMap::new(), walked: None, started, person })
    }

    fn node(&self, id: u64) -> Result<Node> {
        self.nodes.get(&id).cloned().ok_or_else(|| anyhow!("that control is not known; look again"))
    }

    fn keep(&mut self, found: &[(Node, Element)]) {
        for (n, e) in found {
            self.nodes.insert(e.id, n.clone());
        }
    }

    fn words(&self, window: u32, atom: u32) -> Vec<u32> {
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

    fn describe(&self, window: u32, active: u32) -> Option<Window> {
        let g = self.x.get_geometry(window).ok()?.reply().ok()?;
        let at = self.x.translate_coordinates(window, self.root, 0, 0).ok()?.reply().ok()?;
        let class = self.x.get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256).ok()?.reply().ok()?;
        let app = class.value.split(|b| *b == 0).filter(|s| !s.is_empty()).last().unwrap_or_default();
        Some(Window {
            id: u64::from(window),
            pid: self.words(window, self.atoms.pid).first().copied().unwrap_or(0),
            app: String::from_utf8_lossy(app).into_owned(),
            title: self.title(window),
            rect: Rect { x: at.dst_x.into(), y: at.dst_y.into(), w: g.width.into(), h: g.height.into() },
            focused: window == active,
        })
    }

    /// A window manager answers `_NET_ACTIVE_WINDOW`; without one the X focus does.
    fn managed(&self) -> bool {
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
        until(Duration::from_millis(800), || self.active() == window)
            .then_some(())
            .ok_or_else(|| anyhow!("the window did not take the keyboard"))
    }

    fn fake(&self, kind: u8, detail: u8, x: i32, y: i32) -> Result<()> {
        // The server keeps the pointer on the screen; this only fits the wire type.
        let coord = |v: i32| v.clamp(0, i32::from(i16::MAX)) as i16;
        self.x.xtest_fake_input(kind, detail, 0, self.root, coord(x), coord(y), 0)?;
        Ok(())
    }

    /// Everything sent so far has been processed by the server.
    fn settle(&self) -> Result<()> {
        self.x.get_input_focus()?.reply()?;
        Ok(())
    }

    fn click(&self, x: i32, y: i32, button: u8, count: u8) -> Result<()> {
        self.fake(MOTION, 0, x, y)?;
        for _ in 0..count.max(1) {
            self.fake(DOWN, button, 0, 0)?;
            self.fake(UP, button, 0, 0)?;
        }
        self.settle()
    }

    fn keys(&self) -> Result<Keys> {
        let s = self.x.setup();
        let (low, high) = (s.min_keycode, s.max_keycode);
        let r = self.x.get_keyboard_mapping(low, high - low + 1)?.reply()?;
        let per = usize::from(r.keysyms_per_keycode);
        let (mut map, mut spare) = (HashMap::new(), Vec::new());
        for (i, syms) in r.keysyms.chunks(per.max(1)).enumerate() {
            let code = low + i as u8;
            if syms.iter().all(|s| *s == 0) {
                spare.push(code);
            }
            for (level, sym) in syms.iter().take(2).enumerate().filter(|(_, s)| **s != 0) {
                map.entry(*sym).or_insert((code, level == 1));
            }
        }
        Ok(Keys { per, map, spare })
    }

    fn tap(&self, code: u8, shift: Option<u8>) -> Result<()> {
        if let Some(s) = shift {
            self.fake(PRESS, s, 0, 0)?;
        }
        self.fake(PRESS, code, 0, 0)?;
        self.fake(RELEASE, code, 0, 0)?;
        if let Some(s) = shift {
            self.fake(RELEASE, s, 0, 0)?;
        }
        Ok(())
    }

    fn kind(&self, text: &str) -> Result<()> {
        let keys = self.keys()?;
        let shift = keys.map.get(&0xffe1).map(|k| k.0).ok_or_else(|| anyhow!("the keyboard has no Shift key"))?;
        let locked = u16::from(self.x.query_pointer(self.root)?.reply()?.mask) & 2 != 0;
        let syms: Vec<(char, u32)> = text.chars().map(|c| (c, keysym(c))).collect();
        let mut rest = syms.as_slice();
        while !rest.is_empty() {
            // As much text as the spare keycodes can cover in one remap.
            let mut extra: Vec<u32> = Vec::new();
            let mut n = 0;
            for (_, s) in rest {
                if !keys.map.contains_key(s) && !extra.contains(s) {
                    if extra.len() == keys.spare.len() {
                        break;
                    }
                    extra.push(*s);
                }
                n += 1;
            }
            if n == 0 {
                bail!("the keyboard has no free key to type {:?} with", rest[0].0);
            }
            for (sym, code) in extra.iter().zip(&keys.spare) {
                self.x.change_keyboard_mapping(1, *code, keys.per as u8, &vec![*sym; keys.per])?;
            }
            if !extra.is_empty() {
                self.settle()?;
                std::thread::sleep(Duration::from_millis(15));
            }
            let sent = (|| -> Result<()> {
                for (c, s) in &rest[..n] {
                    match keys.map.get(s) {
                        Some((code, up)) => {
                            self.tap(*code, (*up != (locked && c.is_alphabetic())).then_some(shift))?;
                        }
                        None => {
                            let at = extra.iter().position(|e| e == s).unwrap_or(0);
                            self.tap(keys.spare[at], None)?;
                        }
                    }
                }
                self.settle()
            })();
            if !extra.is_empty() {
                // The application reads the map after the event; give it that time.
                std::thread::sleep(Duration::from_millis(40));
                for code in &keys.spare[..extra.len()] {
                    self.x.change_keyboard_mapping(1, *code, keys.per as u8, &vec![0; keys.per])?;
                }
                self.settle()?;
            }
            sent?;
            rest = &rest[n..];
        }
        Ok(())
    }

    fn chord(&self, chord: &[String]) -> Result<()> {
        let keys = self.keys()?;
        let codes = chord
            .iter()
            .map(|k| {
                let sym = named(k).ok_or_else(|| anyhow!("no key is called {k:?}"))?;
                keys.map.get(&sym).map(|c| c.0).ok_or_else(|| anyhow!("this keyboard has no {k:?} key"))
            })
            .collect::<Result<Vec<u8>>>()?;
        let mut sent = Ok(());
        for code in &codes {
            sent = sent.and_then(|()| self.fake(PRESS, *code, 0, 0));
        }
        // Released whatever happened above: a held key outlives this process.
        for code in codes.iter().rev() {
            self.fake(RELEASE, *code, 0, 0)?;
        }
        self.settle()?;
        sent
    }

    async fn apps(&self) -> Result<Vec<Node>> {
        let root = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        self.children(&root).await
    }

    async fn bus(&self) -> Result<&zbus::Connection> {
        if let Some(bus) = self.bus.get() {
            return Ok(bus);
        }
        let bus = accessibility().await.context("the accessibility bus is not running")?;
        Ok(self.bus.get_or_init(|| bus))
    }

    async fn call<B, R>(&self, n: &Node, interface: &str, method: &str, body: &B) -> Result<R>
    where
        B: serde::Serialize + DynamicType,
        R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
    {
        let bus = self.bus().await?;
        let reply = bus.call_method(Some(n.bus.as_str()), n.path.as_str(), Some(interface), method, body);
        let late = async {
            async_io::Timer::after(WAIT).await;
            Err(zbus::Error::Failure("the application did not answer".into()))
        };
        let m = futures_util::future::select(Box::pin(reply), Box::pin(late)).await.factor_first().0?;
        Ok(m.body().deserialize::<R>()?)
    }

    async fn read<T>(&self, n: &Node, interface: &str, name: &str) -> Result<T>
    where
        T: TryFrom<zbus::zvariant::OwnedValue>,
        T::Error: std::fmt::Display,
    {
        let v: zbus::zvariant::OwnedValue =
            self.call(n, "org.freedesktop.DBus.Properties", "Get", &(interface, name)).await?;
        T::try_from(v).map_err(|e| anyhow!("{name}: {e}"))
    }

    async fn children(&self, n: &Node) -> Result<Vec<Node>> {
        let list: Vec<(String, OwnedObjectPath)> = self.call(n, ACCESSIBLE, "GetChildren", &()).await?;
        Ok(list.into_iter().map(|(bus, path)| Node { bus, path: path.to_string() }).collect())
    }

    async fn pid(&self, bus: &str) -> u32 {
        let dbus = Node { bus: "org.freedesktop.DBus".into(), path: "/org/freedesktop/DBus".into() };
        self.call(&dbus, "org.freedesktop.DBus", "GetConnectionUnixProcessID", &(bus,)).await.unwrap_or(0)
    }

    async fn element(&self, n: &Node, window: u64, pid: u32) -> Result<(u32, Element)> {
        let role = self.call::<_, u32>(n, ACCESSIBLE, "GetRole", &());
        let name = self.read::<String>(n, ACCESSIBLE, "Name");
        let state = self.call::<_, Vec<u32>>(n, ACCESSIBLE, "GetState", &());
        let place = self.call::<_, (i32, i32, i32, i32)>(n, COMPONENT, "GetExtents", &(0u32,));
        let (role, name, state, place) = join4(role, name, state, place).await;
        let role = role?;
        let state = State(state.unwrap_or_default());
        let (x, y, w, h) = place.unwrap_or_default();
        Ok((
            role,
            Element {
                id: n.id(),
                role: kind(role),
                name: name.unwrap_or_default(),
                value: None,
                rect: Rect { x, y, w, h },
                window,
                pid,
                enabled: state.has(SENSITIVE) || state.has(ENABLED),
                focused: state.has(FOCUSED),
                showing: state.has(SHOWING) && w > 0 && h > 0,
                secret: role == PASSWORD,
            },
        ))
    }

    /// Breadth first, each level asked at once, so a walk costs its depth in
    /// round trips and not its size.
    async fn walk(&self, top: Node, window: u64, pid: u32, all: bool) -> Vec<(Node, u32, Element)> {
        let (mut out, mut seen) = (Vec::new(), HashSet::new());
        let mut level = vec![top];
        for _ in 0..DEPTH {
            level.retain(|n| seen.insert(n.clone()));
            level.truncate(NODES.saturating_sub(out.len()));
            if level.is_empty() {
                break;
            }
            let read = join_all(level.iter().map(|n| async move {
                let (e, c) = join(self.element(n, window, pid), self.children(n)).await;
                (n.clone(), e, c.unwrap_or_default())
            }))
            .await;
            level = Vec::new();
            for (n, e, children) in read {
                let Ok((role, e)) = e else { continue };
                // A hidden branch holds nothing a person can see, but a
                // background tab still holds a terminal.
                let open = all || e.showing || out.len() < 3 || matches!(e.role, Role::Other);
                if open && !matches!(e.role, Role::Terminal) {
                    level.extend(children);
                }
                out.push((n, role, e));
            }
        }
        out
    }

    async fn string(&self, n: &Node, tail: usize) -> Result<String> {
        let count: i32 = self.read(n, TEXT, "CharacterCount").await?;
        let from = count.saturating_sub(i32::try_from(tail).unwrap_or(i32::MAX)).max(0);
        self.call(n, TEXT, "GetText", &(from, count)).await
    }

    fn reach(&mut self, id: u64) -> Result<()> {
        let node = self.node(id)?;
        let (pid, title) = block_on(async {
            // Every notebook on the way up shows the page this control is on.
            let (mut at, mut title) = (node.clone(), String::new());
            for _ in 0..DEPTH {
                let Ok((bus, path)) = self.read::<Ref>(&at, ACCESSIBLE, "Parent").await.map(|r| (r.0, r.1)) else { break };
                let up = Node { bus, path: path.to_string() };
                match self.call::<_, u32>(&up, ACCESSIBLE, "GetRole", &()).await {
                    Ok(TABS) => {
                        let index: i32 = self.call(&at, ACCESSIBLE, "GetIndexInParent", &()).await?;
                        let _: bool = self.call(&up, SELECTION, "SelectChild", &(index,)).await?;
                    }
                    Ok(FRAME) => {
                        title = self.read(&up, ACCESSIBLE, "Name").await.unwrap_or_default();
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
                at = up;
            }
            Ok::<_, anyhow::Error>((self.pid(&node.bus).await, title))
        })?;
        // The frame's name may have changed with its page, so read it after the switch.
        let place = block_on(self.element(&node, 0, pid))?.1.rect;
        let (cx, cy) = place.center();
        let own: Vec<Window> = self.windows()?.into_iter().filter(|w| w.pid == pid || w.pid == 0).collect();
        let window = own
            .iter()
            .find(|w| w.title == title && w.rect.holds(cx, cy))
            .or_else(|| own.iter().find(|w| w.title == title))
            .or_else(|| own.iter().find(|w| w.rect.holds(cx, cy)))
            .ok_or_else(|| anyhow!("no window shows that control"))?;
        self.focus(window.id as u32)?;
        let _: Result<bool> = block_on(self.call(&node, COMPONENT, "GrabFocus", &()));
        until(Duration::from_millis(800), || {
            block_on(self.call::<_, Vec<u32>>(&node, ACCESSIBLE, "GetState", &())).is_ok_and(|s| State(s).has(FOCUSED))
        })
        .then_some(())
        .ok_or_else(|| anyhow!("that control did not take the keyboard"))
    }

    fn press(&mut self, id: u64) -> Result<()> {
        let node = self.node(id)?;
        let (_, e) = block_on(self.element(&node, 0, 0)).context("that control is gone")?;
        if !e.enabled {
            bail!("{:?} is disabled", e.name);
        }
        let done = block_on(async {
            let n: i32 = self.read(&node, ACTION, "NActions").await?;
            if n < 1 {
                bail!("no action");
            }
            self.call::<_, bool>(&node, ACTION, "DoAction", &(0i32,)).await
        });
        if matches!(done, Ok(true)) {
            return Ok(());
        }
        if !e.showing {
            bail!("{:?} is not on the screen", e.name);
        }
        let (x, y) = e.rect.center();
        self.click(x, y, 1, 1)
    }
}

impl Native for Linux {
    fn windows(&mut self) -> Result<Vec<Window>> {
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
        // Front first.
        Ok(ids.into_iter().rev().filter_map(|w| self.describe(w, active)).collect())
    }

    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        let all = self.windows()?;
        let window = match window {
            Some(id) => all.into_iter().find(|w| w.id == id).ok_or_else(|| anyhow!("that window is gone"))?,
            None => {
                let at = all.iter().position(|w| w.focused).unwrap_or(0);
                all.into_iter().nth(at).ok_or_else(|| anyhow!("no window is open"))?
            }
        };
        let me = &*self;
        let found = block_on(async {
            let apps = self.apps().await?;
            let pids = join_all(apps.iter().map(|a| self.pid(&a.bus))).await;
            let own: Vec<Node> =
                apps.into_iter().zip(pids).filter(|(_, p)| *p == window.pid && *p != 0).map(|(a, _)| a).collect();
            let mut frames = Vec::new();
            for app in &own {
                for f in self.children(app).await.unwrap_or_default() {
                    if let Ok((_, e)) = self.element(&f, window.id, window.pid).await {
                        frames.push((f, e));
                    }
                }
            }
            if frames.is_empty() {
                bail!("{} describes no controls to accessibility", window.app);
            }
            let best = frames
                .iter()
                .position(|(_, e)| e.name == window.title && near(e.rect, window.rect))
                .or_else(|| frames.iter().position(|(_, e)| e.name == window.title))
                .or_else(|| frames.iter().position(|(_, e)| near(e.rect, window.rect)))
                .unwrap_or(0);
            let top = frames.swap_remove(best).0;
            let mut found = self.walk(top, window.id, window.pid, false).await;
            found.retain(|(_, _, e)| e.showing && (e.role != Role::Other || !e.name.is_empty()));
            let values = join_all(found.iter().map(|(n, _, e)| async move {
                match e.role {
                    Role::Field if !e.secret => me.string(n, 500).await.ok(),
                    _ => None,
                }
            }))
            .await;
            for ((_, _, e), v) in found.iter_mut().zip(values) {
                e.value = v;
            }
            Ok(found.into_iter().map(|(n, _, e)| (n, e)).collect::<Vec<_>>())
        })?;
        self.keep(&found);
        Ok(Tree { window, elements: found.into_iter().map(|(_, e)| e).collect() })
    }

    fn terminals(&mut self) -> Result<Vec<Element>> {
        let apps = block_on(self.apps())?;
        // A new tab or application is found by the full walk, every five
        // seconds; in between only the terminals already known are read.
        let stale = self.walked.is_none_or(|t| t.elapsed() > Duration::from_secs(5))
            || self.shells.keys().any(|b| !apps.iter().any(|a| a.bus == *b));
        if stale {
            let found = block_on(join_all(apps.iter().map(|app| async {
                let frames = self.children(app).await.unwrap_or_default();
                let walks = join_all(frames.iter().map(|f| self.walk(f.clone(), 0, 0, true))).await;
                let shells = frames.into_iter().zip(walks).flat_map(|(f, walk)| {
                    walk.into_iter().filter(|(_, _, e)| e.role == Role::Terminal).map(move |t| (t.0, f.clone()))
                });
                (app.bus.clone(), shells.collect::<Vec<_>>())
            })));
            self.shells = found.into_iter().filter(|(_, t)| !t.is_empty()).collect();
            self.walked = Some(Instant::now());
        }
        let windows = self.windows()?;
        let (me, windows) = (&*self, &windows);
        let found: Vec<(Node, Element)> = block_on(async {
            let mut out = Vec::new();
            for (bus, nodes) in &me.shells {
                let pid = me.pid(bus).await;
                let read = join_all(nodes.iter().map(|(n, f)| async move {
                    let (e, title, frame) = join3(
                        me.element(n, 0, pid),
                        me.read::<String>(n, ACCESSIBLE, "Description"),
                        me.element(f, 0, pid),
                    )
                    .await;
                    let (mut e, frame) = (e.ok()?.1, frame.ok()?.1);
                    // The tab's own title; every widget is named "Terminal".
                    if let Some(t) = title.ok().filter(|t| !t.is_empty()) {
                        e.name = t;
                    }
                    e.window = belongs(&frame, windows);
                    Some((n.clone(), e))
                }))
                .await;
                out.extend(read.into_iter().flatten());
            }
            out
        });
        self.keep(&found);
        let mut out: Vec<Element> = found.into_iter().map(|(_, e)| e).collect();
        out.sort_by_key(|e| e.id);
        Ok(out)
    }

    fn text(&mut self, element: u64, tail: usize) -> Result<String> {
        let node = self.node(element)?;
        block_on(async {
            if self.call::<_, u32>(&node, ACCESSIBLE, "GetRole", &()).await.context("that control is gone")? == PASSWORD {
                bail!("a password field is never read");
            }
            self.string(&node, tail).await
        })
    }

    fn act(&mut self, act: &Act) -> Result<()> {
        match act {
            Act::Press { element } => self.press(*element),
            Act::Reach { element } => self.reach(*element),
            Act::Click { x, y, button, count } => {
                let button = match button {
                    Button::Left => 1,
                    Button::Middle => 2,
                    Button::Right => 3,
                };
                self.click(*x, *y, button, *count)
            }
            Act::Move { x, y } => {
                self.fake(MOTION, 0, *x, *y)?;
                self.settle()
            }
            Act::Drag { from, to } => {
                self.fake(MOTION, 0, from.0, from.1)?;
                self.fake(DOWN, 1, 0, 0)?;
                // Toolkits start a drag only after several motions past a threshold.
                let moved = (1..=8).try_for_each(|i| {
                    std::thread::sleep(Duration::from_millis(8));
                    let step = |a: i32, b: i32| a + (b - a) * i / 8;
                    self.fake(MOTION, 0, step(from.0, to.0), step(from.1, to.1))?;
                    self.settle()
                });
                self.fake(UP, 1, 0, 0)?;
                self.settle()?;
                moved
            }
            Act::Scroll { x, y, lines } => {
                self.fake(MOTION, 0, *x, *y)?;
                let button = if *lines > 0 { 4 } else { 5 };
                for _ in 0..lines.unsigned_abs().min(200) {
                    self.fake(DOWN, button, 0, 0)?;
                    self.fake(UP, button, 0, 0)?;
                }
                self.settle()
            }
            Act::Type { text } => self.kind(text),
            Act::Keys { chord } => self.chord(chord),
            Act::Focus { window } => self.focus(u32::try_from(*window).context("no such window")?),
            Act::Open { target } => open(target),
        }
    }

    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        let (sw, sh) = self.screen()?;
        let r = rect.unwrap_or(Rect { x: 0, y: 0, w: sw, h: sh });
        let (x, y) = (r.x.clamp(0, sw), r.y.clamp(0, sh));
        let (w, h) = ((r.x + r.w).clamp(0, sw) - x, (r.y + r.h).clamp(0, sh) - y);
        if w <= 0 || h <= 0 {
            bail!("that area is off the screen");
        }
        let image = self
            .x
            .get_image(ImageFormat::Z_PIXMAP, self.root, x as i16, y as i16, w as u16, h as u16, !0)?
            .reply()?;
        let mut rgba = image.data;
        if rgba.len() != (w * h * 4) as usize {
            bail!("the display is not 32 bits per pixel");
        }
        for p in rgba.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        Ok(Shot { w: w as u32, h: h as u32, rgba })
    }

    fn screen(&mut self) -> Result<(i32, i32)> {
        let g = self.x.get_geometry(self.root)?.reply()?;
        Ok((i32::from(g.width), i32::from(g.height)))
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        let p = self.x.query_pointer(self.root)?.reply()?;
        Ok((i32::from(p.root_x), i32::from(p.root_y)))
    }

    fn idle(&mut self) -> Result<Duration> {
        Ok(self.started.elapsed().saturating_sub(Duration::from_millis(self.person.load(Ordering::Relaxed))))
    }
}

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const TEXT: &str = "org.a11y.atspi.Text";
const ACTION: &str = "org.a11y.atspi.Action";
const SELECTION: &str = "org.a11y.atspi.Selection";

/// AtspiRole numbers this file tells apart.
const FRAME: u32 = 23;
const TABS: u32 = 38;
const PASSWORD: u32 = 40;

/// AtspiStateType bit numbers.
const ENABLED: u32 = 8;
const FOCUSED: u32 = 12;
const SENSITIVE: u32 = 24;
const SHOWING: u32 = 25;

struct State(Vec<u32>);

impl State {
    fn has(&self, bit: u32) -> bool {
        self.0.get((bit / 32) as usize).is_some_and(|w| w & (1 << (bit % 32)) != 0)
    }
}

/// An object reference as a property holds it.
struct Ref(String, OwnedObjectPath);

impl TryFrom<zbus::zvariant::OwnedValue> for Ref {
    type Error = zbus::zvariant::Error;
    fn try_from(v: zbus::zvariant::OwnedValue) -> std::result::Result<Self, Self::Error> {
        let (bus, path) = <(String, OwnedObjectPath)>::try_from(v)?;
        Ok(Self(bus, path))
    }
}

fn kind(role: u32) -> Role {
    match role {
        43 | 62 => Role::Button,
        88 => Role::Link,
        11 | 40 | 61 | 79 => Role::Field,
        7 | 8 => Role::Check,
        44 | 45 => Role::Radio,
        33 | 34 => Role::Menu,
        32 | 35 | 91 | 56 => Role::Item,
        37 => Role::Tab,
        51 | 52 => Role::Slider,
        26 | 27 => Role::Image,
        29 | 73 | 83 | 116 => Role::Text,
        60 => Role::Terminal,
        _ => Role::Other,
    }
}

/// The one X window a frame is drawn in, or 0 when several fit equally.
fn belongs(frame: &Element, windows: &[Window]) -> u64 {
    let one = |fit: &dyn Fn(&Window) -> bool| {
        let mut fits = windows.iter().filter(|w| w.pid == frame.pid && fit(w));
        fits.next().filter(|_| fits.next().is_none()).map(|w| w.id)
    };
    one(&|w| w.title == frame.name)
        .or_else(|| one(&|w| w.title == frame.name && near(w.rect, frame.rect)))
        .unwrap_or(0)
}

fn near(a: Rect, b: Rect) -> bool {
    // Client-side shadows put the two up to this far apart.
    [(a.x, b.x), (a.y, b.y), (a.w, b.w), (a.h, b.h)].iter().all(|(p, q)| (p - q).abs() <= 80)
}

fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn keysym(c: char) -> u32 {
    match c {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        ' '..='~' | '\u{a0}'..='\u{ff}' => c as u32,
        _ => 0x0100_0000 | c as u32,
    }
}

fn named(key: &str) -> Option<u32> {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(keysym(c.to_ascii_lowercase()));
    }
    let k = key.to_ascii_lowercase();
    if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
        return Some(0xffbd + n);
    }
    Some(match k.as_str() {
        "ctrl" | "control" => 0xffe3,
        "shift" => 0xffe1,
        "alt" | "option" => 0xffe9,
        "super" | "cmd" | "command" | "meta" | "win" => 0xffeb,
        "enter" | "return" => 0xff0d,
        "esc" | "escape" => 0xff1b,
        "tab" => 0xff09,
        "space" => 0x20,
        "backspace" => 0xff08,
        "delete" | "del" => 0xffff,
        "insert" => 0xff63,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        _ => return None,
    })
}

fn open(target: &str) -> Result<()> {
    let target = target.trim();
    if target.is_empty() || target.starts_with('-') {
        bail!("nothing to open");
    }
    let mut run = if target.contains("://") || target.ends_with(".desktop") {
        let mut c = std::process::Command::new(if target.contains("://") { "xdg-open" } else { "gtk-launch" });
        c.arg(target);
        c
    } else {
        std::process::Command::new(target)
    };
    let mut child = run
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("cannot open {target}"))?;
    // Collected when it ends, so it leaves no zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}

async fn accessibility() -> Result<zbus::Connection> {
    let session = zbus::Connection::session().await?;
    let reply = session
        .call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &())
        .await?;
    let address: String = reply.body().deserialize()?;
    Ok(zbus::connection::Builder::address(address.as_str())?.build().await?)
}

/// Raw input from every device but the XTEST ones, so what `act` sends is
/// never taken for the person.
fn listen(person: Arc<AtomicU64>, started: Instant) -> Result<()> {
    let (x, screen) = x11rb::connect(None)?;
    let root = x.setup().roots[screen].root;
    x.xinput_xi_query_version(2, 2)?.reply().context("the X server has no XInput 2")?;
    let ours: HashSet<u16> = x
        .xinput_xi_query_device(xinput::Device::ALL)?
        .reply()?
        .infos
        .iter()
        .filter(|d| String::from_utf8_lossy(&d.name).contains("XTEST"))
        .map(|d| d.deviceid)
        .collect();
    let mask = xinput::XIEventMask::RAW_KEY_PRESS
        | xinput::XIEventMask::RAW_BUTTON_PRESS
        | xinput::XIEventMask::RAW_MOTION;
    let select = xinput::EventMask { deviceid: xinput::Device::ALL_MASTER.into(), mask: vec![mask] };
    x.xinput_xi_select_events(root, &[select])?.check()?;
    std::thread::Builder::new().name("idle".into()).spawn(move || {
        while let Ok(event) = x.wait_for_event() {
            let source = match event {
                Event::XinputRawKeyPress(e) => e.sourceid,
                Event::XinputRawButtonPress(e) => e.sourceid,
                Event::XinputRawMotion(e) => e.sourceid,
                _ => continue,
            };
            if !ours.contains(&source) {
                person.store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
            }
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_names() {
        assert_eq!(named("ctrl"), Some(0xffe3));
        assert_eq!(named("F5"), Some(0xffc2));
        assert_eq!(named("T"), Some(u32::from('t')));
        assert_eq!(named("nope"), None);
    }

    #[test]
    fn text_maps_to_keysyms() {
        assert_eq!(keysym('a'), 0x61);
        assert_eq!(keysym('é'), 0xe9);
        assert_eq!(keysym('你'), 0x0100_4f60);
        assert_eq!(keysym('\n'), 0xff0d);
    }

    #[test]
    fn ids_fit_a_json_number() {
        for i in 0..1000 {
            assert!(Node { bus: ":1.2".into(), path: format!("/a/{i}") }.id() <= ID);
        }
    }

    #[test]
    fn state_bits_cross_words() {
        let s = State(vec![1 << 12, 1]);
        assert!(s.has(FOCUSED) && s.has(32) && !s.has(SHOWING) && !s.has(99));
    }

    #[test]
    fn a_frame_two_windows_fit_belongs_to_neither() {
        let at = |x| Rect { x, y: 0, w: 800, h: 600 };
        let win = |id, title: &str, x| Window {
            id, pid: 7, app: "t".into(), title: title.into(), rect: at(x), focused: false,
        };
        let frame = Element {
            id: 1, role: Role::Other, name: "zsh".into(), value: None, rect: at(10), window: 0, pid: 7,
            enabled: true, focused: false, showing: true, secret: false,
        };
        assert_eq!(belongs(&frame, &[win(1, "zsh", 0), win(2, "vim", 0)]), 1);
        assert_eq!(belongs(&frame, &[win(1, "zsh", 0), win(2, "zsh", 900)]), 1);
        assert_eq!(belongs(&frame, &[win(1, "zsh", 0), win(2, "zsh", 20)]), 0);
        assert_eq!(belongs(&frame, &[win(1, "vim", 0)]), 0);
    }

    #[test]
    fn an_option_is_not_a_program() {
        assert!(open("--help").is_err() && open("  ").is_err());
    }
}
