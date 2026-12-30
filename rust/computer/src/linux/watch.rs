//! What changes on the desktop, as it is told to us: X events (the person's
//! input, windows) and AT-SPI events (controls and terminal text). Nothing is
//! polled. Input this process sends is written down first, so it is never taken
//! for the person's; any other input, a remote desktop's included, is theirs.

use super::a11y::{Bus, Node};
use super::shells::Shells;
use anyhow::{anyhow, bail, Context, Result};
use futures_util::future::join_all;
use futures_util::StreamExt;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use x11rb::connection::Connection as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask,
    WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use zbus::zvariant::{OwnedValue, Value};

/// How long an event of ours may take to come back from the server.
const ECHO: Duration = Duration::from_secs(2);

/// Input of ours on its way through the server: kind, detail and, for a
/// motion, where to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Sent {
    pub kind: u8,
    pub detail: u8,
    pub at: (i32, i32),
}

struct State {
    /// Counts everything `wait` wakes for; `seen` is where it last returned.
    seq: u64,
    seen: u64,
    /// Windows made, moved, raised or renamed.
    windows: u64,
    /// What each application that has been heard from says changed.
    apps: HashMap<String, Heard>,
    person: Instant,
    /// Where the pointer rested, where it was last seen, and when it moved.
    rest: (i32, i32),
    last: (i32, i32),
    moved: Instant,
    sent: VecDeque<(Sent, Instant)>,
    /// Why the person's input can no longer be seen.
    dead: Option<String>,
    /// Why applications' changes can no longer be heard.
    deaf: bool,
}

/// One control that changed, or one under which things did.
#[derive(Clone, Debug)]
pub(super) struct Change {
    pub path: String,
    pub below: bool,
}

#[derive(Default)]
struct Heard {
    count: u64,
    log: VecDeque<(u64, Change)>,
}

/// A hand resting on a mouse or pad drifts: motion is the person's only once the
/// pointer is this far, in pixels, from where it rested before moving.
const DRIFT: f64 = 24.0;
/// The pointer rests once it has not moved for this long.
const STILL: Duration = Duration::from_secs(2);

fn pointer(x: &RustConnection, root: u32) -> Result<(i32, i32)> {
    let at = x.query_pointer(root)?.reply()?;
    Ok((at.root_x.into(), at.root_y.into()))
}

/// Changes kept for one application; a reader further behind reads all again.
const LOG: usize = 512;

pub(super) struct Watch {
    state: Mutex<State>,
    bell: Condvar,
    pub shells: Arc<Shells>,
}

impl Watch {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn sending(&self, sent: Sent) {
        let now = Instant::now();
        let mut s = self.lock();
        while s.sent.front().is_some_and(|(_, at)| now - *at > ECHO) {
            s.sent.pop_front();
        }
        s.sent.push_back((sent, now));
    }

    /// One key, button or motion. `place` is where a motion left the pointer.
    fn input(&self, from_xtest: bool, got: Sent, place: Option<(i32, i32)>) {
        let now = Instant::now();
        let mut s = self.lock();
        let mine = from_xtest
            && s.sent
                .iter()
                .position(|(sent, at)| *sent == got && now - *at <= ECHO)
                .map(|i| s.sent.remove(i))
                .is_some();
        if let Some(at) = place {
            if now - s.moved > STILL {
                s.rest = s.last;
            }
            (s.last, s.moved) = (at, now);
            if mine {
                s.rest = at;
            } else if f64::from(at.0 - s.rest.0).hypot(f64::from(at.1 - s.rest.1)) <= DRIFT {
                return;
            }
        }
        if !mine {
            s.person = now;
            s.seq += 1;
            self.bell.notify_all();
        }
    }

    fn windows_changed(&self) {
        let mut s = self.lock();
        s.windows += 1;
        s.seq += 1;
        self.bell.notify_all();
    }

    fn app_changed(&self, bus: &str, change: Change) {
        let mut s = self.lock();
        let app = s.apps.entry(bus.to_owned()).or_default();
        app.count += 1;
        let at = app.count;
        app.log.push_back((at, change));
        if app.log.len() > LOG {
            app.log.pop_front();
        }
        s.seq += 1;
        self.bell.notify_all();
    }

    /// Where one application stands, to tell later whether something read now
    /// still holds. `None` when changes cannot be heard, or this application has
    /// never said anything: one that may tell of nothing is read afresh every
    /// time.
    pub fn mark(&self, bus: &str) -> Option<u64> {
        let s = self.lock();
        let heard = s.apps.get(bus)?.count;
        (!s.deaf && s.dead.is_none()).then_some(heard)
    }

    /// Takes an application's word that it tells of its changes, before it has
    /// had any to tell.
    pub fn trust(&self, bus: &str) {
        self.lock().apps.entry(bus.to_owned()).or_default();
    }

    /// Sleeps until `done`, asking again each time something is heard, for no
    /// longer than `limit`.
    pub fn until(&self, limit: Duration, mut done: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + limit;
        loop {
            let seq = self.lock().seq;
            if done() {
                return true;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            drop(self.bell.wait_timeout_while(self.lock(), left, |s| s.seq == seq));
        }
    }

    /// What one application said changed after `from`, if all of it is kept.
    pub fn since(&self, bus: &str, from: u64) -> Option<Vec<Change>> {
        let s = self.lock();
        let app = s.apps.get(bus)?;
        let kept = app.log.front().is_some_and(|(at, _)| *at <= from + 1);
        (app.count == from || kept).then(|| app.log.iter().filter(|(at, _)| *at > from).map(|c| c.1.clone()).collect())
    }

    /// Where the windows stand, to tell later whether a list of them holds.
    pub fn windows(&self) -> Option<u64> {
        let s = self.lock();
        s.dead.is_none().then_some(s.windows)
    }

    pub fn deafen(&self) {
        self.lock().deaf = true;
    }

    pub fn deaf(&self) -> bool {
        self.lock().deaf
    }

    /// Time since the person's last input.
    pub fn idle(&self) -> Result<Duration> {
        let s = self.lock();
        match &s.dead {
            Some(why) => Err(anyhow!("the person's input can no longer be seen: {why}")),
            None => Ok(s.person.elapsed()),
        }
    }

    /// Until something changes that no earlier `wait` returned for.
    pub fn wait(&self, within: Duration) -> Result<bool> {
        let end = Instant::now().checked_add(within);
        let mut s = self.lock();
        loop {
            if let Some(why) = &s.dead {
                bail!("the desktop can no longer be watched: {why}");
            }
            if s.seq != s.seen {
                s.seen = s.seq;
                return Ok(true);
            }
            let left = end.map_or(Duration::from_secs(3600), |e| e.saturating_duration_since(Instant::now()));
            if left.is_zero() {
                return Ok(false);
            }
            s = self.bell.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Until one application has said something and then been quiet for
    /// `quiet`, or `limit` has passed.
    pub fn settle(&self, bus: &str, quiet: Duration, limit: Duration) {
        let end = Instant::now() + limit;
        let count = |s: &State| s.apps.get(bus).map_or(0, |a| a.count);
        let mut s = self.lock();
        let (from, mut last) = (count(&s), count(&s));
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            let (next, timed) = self.bell.wait_timeout(s, left.min(quiet)).unwrap_or_else(|e| e.into_inner());
            s = next;
            let now = count(&s);
            if timed.timed_out() && now == last && now != from {
                return;
            }
            last = now;
        }
    }

    /// Subscribes to AT-SPI events. They are read on the bus's own executor.
    pub async fn hear(self: Arc<Self>, bus: &Bus) -> Result<()> {
        let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).build();
        let mut stream = zbus::MessageStream::for_match_rule(rule, &bus.0, Some(4096)).await?;
        let registry = ("org.a11y.atspi.Registry", "/org/a11y/atspi/registry");
        let events = [
            "object:state-changed",
            "object:children-changed",
            "object:property-change",
            "object:text-changed",
            "object:bounds-changed",
            "object:visible-data-changed",
            "object:selection-changed",
            "object:active-descendant-changed",
            "window:",
        ];
        join_all(events.map(|event| async move {
            let body = (event, Vec::<&str>::new(), "");
            super::a11y::call::<_, ()>(&bus.0, registry, "org.a11y.atspi.Registry", "RegisterEvent", &body)
                .await
                .with_context(|| format!("cannot listen for {event}"))
        }))
        .await
        .into_iter()
        .collect::<Result<()>>()?;
        bus.0
            .executor()
            .spawn(
                async move {
                    while let Some(Ok(message)) = stream.next().await {
                        self.event(&message);
                    }
                    self.lock().deaf = true;
                },
                "atspi events",
            )
            .detach();
        Ok(())
    }

    fn event(&self, message: &zbus::Message) {
        let head = message.header();
        let (Some(interface), Some(member), Some(sender), Some(path)) =
            (head.interface(), head.member(), head.sender(), head.path())
        else {
            return;
        };
        if !interface.as_str().starts_with("org.a11y.atspi.Event.") {
            return;
        }
        let bus = sender.as_str();
        let body = message.body();
        let decoded = body.deserialize::<(String, i32, i32, Value<'_>, HashMap<String, OwnedValue>)>().ok();
        let what = decoded.as_ref().map_or("", |d| d.0.as_str()).to_owned();
        // Whether what is under it changed too, or only the control itself.
        let below = match member.as_str() {
            "ChildrenChanged"
            | "BoundsChanged"
            | "VisibleDataChanged"
            | "SelectionChanged"
            | "ActiveDescendantChanged" => true,
            "StateChanged" => matches!(what.as_str(), "showing" | "visible" | "expanded" | "defunct"),
            _ => false,
        };
        self.app_changed(bus, Change { path: path.as_str().to_owned(), below });
        let source = Node { bus: bus.to_owned(), path: path.as_str().to_owned() };
        match member.as_str() {
            "ChildrenChanged" if what.starts_with("add") => {
                let child = decoded
                    .and_then(|d| <(String, zbus::zvariant::OwnedObjectPath)>::try_from(d.3).ok())
                    .map(|(bus, path)| Node { bus, path: path.to_string() });
                self.shells.added(bus, child.unwrap_or(source));
            }
            "TextChanged" | "VisibleDataChanged" => {}
            _ => self.shells.stale(bus),
        }
    }
}

/// The X side: a connection of its own that lives on its own thread. If that
/// connection is lost while the server is there, another takes its place.
pub(super) struct Ears {
    pub watch: Arc<Watch>,
    /// A window of the thread's connection; a message to it ends the thread.
    door: Arc<AtomicU32>,
}

impl Ears {
    pub fn open() -> Result<Self> {
        let now = Instant::now();
        let watch = Arc::new(Watch {
            state: Mutex::new(State {
                seq: 0,
                seen: 0,
                windows: 0,
                apps: HashMap::new(),
                person: now,
                rest: (0, 0),
                last: (0, 0),
                moved: now,
                sent: VecDeque::new(),
                dead: None,
                deaf: false,
            }),
            bell: Condvar::new(),
            shells: Arc::new(Shells::default()),
        });
        // Kept, so a lost connection is made again to the same server.
        let display = std::env::var("DISPLAY").context("no DISPLAY")?;
        let mut line = Line::open(&display)?;
        {
            let mut s = watch.lock();
            s.person = now.checked_sub(line.quiet).unwrap_or(now);
            (s.rest, s.last) = (line.pointer, line.pointer);
        }
        let door = Arc::new(AtomicU32::new(line.door));
        let (heard, at) = (watch.clone(), door.clone());
        std::thread::Builder::new().name("watch".into()).spawn(move || {
            let why = loop {
                let Some(lost) = line.listen(&heard) else { return };
                // Once, not again and again: a server that is gone stays gone.
                match Line::open(&display) {
                    Ok(next) => line = next,
                    Err(e) => break format!("{lost}, and no new connection: {e}"),
                }
                at.store(line.door, Ordering::Release);
                heard.shells.moved();
                heard.windows_changed();
            };
            heard.lock().dead = Some(why);
            heard.bell.notify_all();
        })?;
        Ok(Self { watch, door })
    }

    /// Ends the thread, over any connection to the same server.
    pub fn close(&self, x: &RustConnection) {
        let door = self.door.load(Ordering::Acquire);
        let bye = ClientMessageEvent::new(32, door, AtomEnum::WM_NAME, [0u32; 5]);
        // Waited for: a server may drop what a closing connection left unread.
        let _ = x.send_event(false, door, EventMask::NO_EVENT, bye).map(|sent| sent.check());
    }
}

/// One connection that hears the person and the windows.
struct Line {
    x: RustConnection,
    root: u32,
    door: u32,
    /// The XTEST devices, whose input some program made.
    xtest: HashSet<u16>,
    list: u32,
    active: u32,
    stacking: u32,
    /// The properties of a window that say it changed: its titles and state.
    told: [u32; 4],
    /// Time since the last input, as the server has it.
    quiet: Duration,
    /// Where the pointer was when the connection was made.
    pointer: (i32, i32),
}

impl Line {
    fn open(display: &str) -> Result<Self> {
        let (x, screen) = x11rb::connect(Some(display))?;
        let root = x.setup().roots[screen].root;
        x.xinput_xi_query_version(2, 2)?.reply().context("the X server has no XInput 2")?;
        let xtest: HashSet<u16> = x
            .xinput_xi_query_device(xinput::Device::ALL)?
            .reply()?
            .infos
            .iter()
            .filter(|d| String::from_utf8_lossy(&d.name).contains("XTEST"))
            .map(|d| d.deviceid)
            .collect();
        let raw = xinput::XIEventMask::RAW_KEY_PRESS
            | xinput::XIEventMask::RAW_BUTTON_PRESS
            | xinput::XIEventMask::RAW_MOTION;
        let select = xinput::EventMask { deviceid: xinput::Device::ALL_MASTER.into(), mask: vec![raw] };
        x.xinput_xi_select_events(root, &[select])?.check()?;
        let mask = EventMask::SUBSTRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE;
        x.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(mask))?.check()?;
        let door = x.generate_id()?;
        x.create_window(0, door, root, -1, -1, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new())?;
        let atom = |n: &str| -> Result<u32> { Ok(x.intern_atom(false, n.as_bytes())?.reply()?.atom) };
        let list = atom("_NET_CLIENT_LIST")?;
        let active = atom("_NET_ACTIVE_WINDOW")?;
        let stacking = atom("_NET_CLIENT_LIST_STACKING")?;
        let told = [atom("_NET_WM_NAME")?, AtomEnum::WM_NAME.into(), atom("_NET_WM_STATE")?, atom("_GTK_FRAME_EXTENTS")?];
        let quiet = x
            .screensaver_query_info(root)
            .ok()
            .and_then(|c| c.reply().ok())
            .map_or(0, |r| u64::from(r.ms_since_user_input));
        // A window's title is a property of that window, so each one is asked.
        follow(&x, root, list)?;
        x.flush()?;
        let quiet = Duration::from_millis(quiet);
        let pointer = pointer(&x, root)?;
        Ok(Self { x, root, door, xtest, list, active, stacking, told, quiet, pointer })
    }

    /// Passes on what is heard. `None` when told to end, else why the
    /// connection was lost.
    fn listen(&self, heard: &Watch) -> Option<String> {
        let Self { x, root, door, xtest, list, active, stacking, told, .. } = self;
        let (root, door, list, active) = (*root, *door, *list, *active);
        loop {
            let event = match x.wait_for_event() {
                Ok(event) => event,
                Err(e) => return Some(e.to_string()),
            };
            match event {
                Event::XinputRawKeyPress(e) => heard.input(
                    xtest.contains(&e.sourceid),
                    Sent { kind: xproto::KEY_PRESS_EVENT, detail: e.detail as u8, at: (0, 0) },
                    None,
                ),
                Event::XinputRawButtonPress(e) => heard.input(
                    xtest.contains(&e.sourceid),
                    Sent { kind: xproto::BUTTON_PRESS_EVENT, detail: e.detail as u8, at: (0, 0) },
                    None,
                ),
                Event::XinputRawMotion(e) => {
                    let mut values = e.axisvalues_raw.iter().map(|v| v.integral);
                    let mut axis = |n: u32| {
                        let set = e.valuator_mask.first().is_some_and(|m| m & (1 << n) != 0);
                        set.then(|| values.next()).flatten().unwrap_or(-1)
                    };
                    let at = (axis(0), axis(1));
                    let sent = Sent { kind: xproto::MOTION_NOTIFY_EVENT, detail: 0, at };
                    match pointer(x, root) {
                        Ok(place) => heard.input(xtest.contains(&e.sourceid), sent, Some(place)),
                        Err(e) => return Some(e.to_string()),
                    }
                }
                Event::ClientMessage(e) if e.window == door => return None,
                Event::PropertyNotify(e) if e.window == root && [list, active, *stacking].contains(&e.atom) => {
                    if let Err(e) = follow(x, root, list) {
                        return Some(e.to_string());
                    }
                    heard.windows_changed();
                }
                Event::PropertyNotify(e) if e.window != root && told.contains(&e.atom) => heard.windows_changed(),
                Event::MapNotify(e) => {
                    // Without a window manager there is no client list to follow.
                    let mask = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
                    if x.change_window_attributes(e.window, &mask).and_then(|_| x.flush()).is_err() {
                        return Some("the X connection is gone".into());
                    }
                    heard.windows_changed();
                }
                Event::CreateNotify(_)
                | Event::UnmapNotify(_)
                | Event::DestroyNotify(_)
                | Event::ConfigureNotify(_) => {
                    heard.shells.moved();
                    heard.windows_changed();
                }
                _ => {}
            }
        }
    }
}

fn follow(x: &RustConnection, root: u32, list: u32) -> Result<()> {
    let clients = x.get_property(false, root, list, AtomEnum::ANY, 0, 4096)?.reply()?;
    let mask = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    for window in clients.value32().into_iter().flatten() {
        // It may have closed since the list was written; that is not an error.
        x.change_window_attributes(window, &mask)?.ignore_error();
    }
    x.flush()?;
    Ok(())
}
