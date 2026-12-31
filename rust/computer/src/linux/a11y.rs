//! AT-SPI2 over D-Bus: the calls, one control, and a walk of a window.

use crate::{Element, Rect, Role};
use anyhow::{anyhow, Context, Result};
use futures_util::future::{join, join3, join_all};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue};

const NODES: usize = 4000;
const DEPTH: usize = 40;
const WAIT: Duration = Duration::from_millis(1500);
/// Ids stay inside 53 bits so a JSON client reads them exactly.
pub(super) const ID: u64 = (1 << 53) - 1;

pub(super) const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
pub(super) const COMPONENT: &str = "org.a11y.atspi.Component";
pub(super) const TEXT: &str = "org.a11y.atspi.Text";
pub(super) const EDITABLE: &str = "org.a11y.atspi.EditableText";
pub(super) const VALUE: &str = "org.a11y.atspi.Value";
pub(super) const ACTION: &str = "org.a11y.atspi.Action";
pub(super) const SELECTION: &str = "org.a11y.atspi.Selection";
pub(super) const APPLICATION: &str = "org.a11y.atspi.Application";
pub(super) const CACHE: &str = "org.a11y.atspi.Cache";
/// Where an application keeps what it says of all its objects.
pub(super) const ITEMS: &str = "/org/a11y/atspi/cache";

/// AtspiRole numbers this backend tells apart.
pub(super) const DIALOG: u32 = 16;
pub(super) const FRAME: u32 = 23;
pub(super) const WINDOW: u32 = 69;
pub(super) const TABS: u32 = 38;
pub(super) const PASSWORD: u32 = 40;
pub(super) const SLIDER: u32 = 51;
pub(super) const SPIN: u32 = 52;
pub(super) const TERMINAL: u32 = 60;
pub(super) const BUTTON: u32 = 43;
pub(super) const SCROLLBAR: u32 = 48;
pub(super) const TOOLBAR: u32 = 63;
/// A document, and one that is a web page.
pub(super) const DOCUMENTS: [u32; 2] = [82, 95];

/// AtspiStateType bit numbers.
pub(super) const BUSY: u32 = 3;
const CHECKED: u32 = 4;
const DEFUNCT: u32 = 6;
const ENABLED: u32 = 8;
pub(super) const FOCUSED: u32 = 12;
const PRESSED: u32 = 20;
const SENSITIVE: u32 = 24;
const SHOWING: u32 = 25;
const INDETERMINATE: u32 = 32;
const CHECKABLE: u32 = 41;

/// An accessible object: its owner on the bus and its path there.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Node {
    pub bus: String,
    pub path: String,
}

impl Node {
    pub fn id(&self) -> u64 {
        hashed(self)
    }
}

pub(super) fn hashed(value: &impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish() & ID
}

pub(super) struct State(pub Vec<u32>);

impl State {
    pub fn has(&self, bit: u32) -> bool {
        self.0.get((bit / 32) as usize).is_some_and(|w| w & (1 << (bit % 32)) != 0)
    }

    /// Whether a control that is on or off is on.
    fn on(&self, role: u32) -> Option<bool> {
        let two = matches!(role, 7 | 8 | 44 | 45 | 62) || self.has(CHECKABLE);
        (two && !self.has(INDETERMINATE)).then(|| self.has(CHECKED) || self.has(PRESSED))
    }
}

/// An object reference as a property holds it.
pub(super) struct Ref(String, OwnedObjectPath);

impl Ref {
    pub fn node(self) -> Node {
        Node { bus: self.0, path: self.1.to_string() }
    }
}

impl TryFrom<OwnedValue> for Ref {
    type Error = zbus::zvariant::Error;
    fn try_from(v: OwnedValue) -> std::result::Result<Self, Self::Error> {
        let (bus, path) = <(String, OwnedObjectPath)>::try_from(v)?;
        Ok(Self(bus, path))
    }
}

/// One method call with a bound on how long the other side may take.
pub(super) async fn call<B, R>(
    bus: &zbus::Connection,
    to: (&str, &str),
    interface: &str,
    method: &str,
    body: &B,
) -> Result<R>
where
    B: serde::Serialize + DynamicType,
    R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    let reply = bus.call_method(Some(to.0), to.1, Some(interface), method, body);
    let late = async {
        async_io::Timer::after(WAIT).await;
        Err(zbus::Error::Failure("the application did not answer".into()))
    };
    let m = futures_util::future::select(Box::pin(reply), Box::pin(late)).await.factor_first().0?;
    Ok(m.body().deserialize::<R>()?)
}

/// One object as `GetItems` has it: itself, its application, its parent, its
/// place under it, how many it holds, interfaces, name, role, description,
/// state.
pub(super) type Row = (
    (String, OwnedObjectPath),
    (String, OwnedObjectPath),
    (String, OwnedObjectPath),
    i32,
    i32,
    Vec<String>,
    String,
    u32,
    String,
    Vec<u32>,
);

/// What an application says of one object, short of where it is.
#[derive(Clone)]
pub(super) struct Known {
    role: u32,
    name: String,
    state: Vec<u32>,
    /// What it holds, where the reply lists all of it.
    children: Option<Vec<Node>>,
}

impl Known {
    fn has(&self, bit: u32) -> bool {
        self.state.get((bit / 32) as usize).is_some_and(|w| w & (1 << (bit % 32)) != 0)
    }
}

/// One object as a walk reached it, before it is asked where it is.
struct Met {
    node: Node,
    within: Vec<String>,
    known: Known,
    children: Vec<Node>,
}

/// Every object of an application, from one reply. Empty when nothing was read.
pub(super) type Items = HashMap<Node, Known>;

/// A control as a walk met it.
pub(super) struct Found {
    pub node: Node,
    pub role: u32,
    pub shown: bool,
    pub element: Element,
    pub children: Vec<Node>,
}

/// The accessibility bus.
#[derive(Clone)]
pub(super) struct Bus(
    pub zbus::Connection,
    /// The applications that know only where things are in their windows.
    Arc<Mutex<HashSet<String>>>,
);

impl Bus {
    pub async fn open() -> Result<Self> {
        let session = zbus::Connection::session().await?;
        let address: String =
            call(&session, ("org.a11y.Bus", "/org/a11y/bus"), "org.a11y.Bus", "GetAddress", &()).await?;
        Ok(Self::over(zbus::connection::Builder::address(address.as_str())?.build().await?))
    }

    /// The bus at the other end of a connection.
    pub fn over(connection: zbus::Connection) -> Self {
        Self(connection, Arc::default())
    }

    pub async fn call<B, R>(&self, n: &Node, interface: &str, method: &str, body: &B) -> Result<R>
    where
        B: serde::Serialize + DynamicType,
        R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
    {
        call(&self.0, (&n.bus, &n.path), interface, method, body).await
    }

    pub async fn read<T>(&self, n: &Node, interface: &str, name: &str) -> Result<T>
    where
        T: TryFrom<OwnedValue>,
        T::Error: std::fmt::Display,
    {
        let v: OwnedValue = self.call(n, "org.freedesktop.DBus.Properties", "Get", &(interface, name)).await?;
        T::try_from(v).map_err(|e| anyhow!("{name}: {e}"))
    }

    pub async fn write(&self, n: &Node, interface: &str, name: &str, value: zbus::zvariant::Value<'_>) -> Result<()> {
        self.call(n, "org.freedesktop.DBus.Properties", "Set", &(interface, name, value)).await
    }

    pub async fn children(&self, n: &Node) -> Result<Vec<Node>> {
        let list: Vec<(String, OwnedObjectPath)> = self.call(n, ACCESSIBLE, "GetChildren", &()).await?;
        Ok(list.into_iter().map(|(bus, path)| Node { bus, path: path.to_string() }).collect())
    }

    pub async fn apps(&self) -> Result<Vec<Node>> {
        let root = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        self.children(&root).await.context("the accessibility registry is not answering")
    }

    pub async fn pid(&self, bus: &str) -> u32 {
        let dbus = ("org.freedesktop.DBus", "/org/freedesktop/DBus");
        call(&self.0, dbus, "org.freedesktop.DBus", "GetConnectionUnixProcessID", &(bus,)).await.unwrap_or(0)
    }

    pub async fn role(&self, n: &Node) -> Result<u32> {
        self.call(n, ACCESSIBLE, "GetRole", &()).await
    }

    pub async fn state(&self, n: &Node) -> Result<State> {
        Ok(State(self.call(n, ACCESSIBLE, "GetState", &()).await?))
    }

    pub async fn parent(&self, n: &Node) -> Result<Node> {
        Ok(self.read::<Ref>(n, ACCESSIBLE, "Parent").await?.node())
    }

    /// Where a control is: on the screen, or in its window for an application
    /// that knows no better. GTK 4 puts everything at the screen's corner;
    /// `tree::origin` adds where its window is. Once an application has shown
    /// which it is, each control costs one call.
    async fn extents(&self, n: &Node) -> Result<(i32, i32, i32, i32)> {
        let ask = |coordinates: u32| async move {
            self.call::<_, (i32, i32, i32, i32)>(n, COMPONENT, "GetExtents", &(coordinates,)).await
        };
        let local = || self.1.lock().unwrap_or_else(|e| e.into_inner());
        if local().contains(&n.bus) {
            return ask(1).await;
        }
        let place = ask(0).await?;
        if (place.0, place.1) != (0, 0) {
            return Ok(place);
        }
        let inside = ask(1).await?;
        if (inside.0, inside.1) != (0, 0) {
            local().insert(n.bus.clone());
        }
        Ok(inside)
    }

    /// Every object the application holds, in one call. One that has no such
    /// call, or answers it in another shape, gives nothing and each object is
    /// asked on its own.
    pub async fn items(&self, bus: &str) -> Items {
        let at = Node { bus: bus.into(), path: ITEMS.into() };
        let rows: Vec<Row> = self.call(&at, CACHE, "GetItems", &()).await.unwrap_or_default();
        let node = |(bus, path): &(String, OwnedObjectPath)| Node { bus: bus.clone(), path: path.to_string() };
        // A listing that names a destroyed object is not taken for the whole of
        // what holds it: what took its place may be missing.
        let gone: HashSet<Node> = rows.iter().filter(|r| State(r.9.clone()).has(DEFUNCT)).map(|r| node(&r.0)).collect();
        let mut under: HashMap<Node, Vec<(i32, Node)>> = HashMap::new();
        for row in &rows {
            under.entry(node(&row.2)).or_default().push((row.3, node(&row.0)));
        }
        rows.into_iter()
            .map(|(object, _, _, _, count, _, name, role, _, state)| {
                let object = node(&object);
                let mut held = under.remove(&object).unwrap_or_default();
                held.sort_by_key(|h| h.0);
                let whole = usize::try_from(count) == Ok(held.len())
                    && held.iter().map(|h| h.0).eq(0..count)
                    && held.iter().all(|h| !gone.contains(&h.1));
                let children = whole.then(|| held.into_iter().map(|h| h.1).collect());
                (object, Known { role, name, state, children })
            })
            .collect()
    }

    /// Role, name and state, asked of the object at once.
    async fn facts(&self, n: &Node) -> Result<Known> {
        let name = self.read::<String>(n, ACCESSIBLE, "Name");
        let (role, name, state) = join3(self.role(n), name, self.state(n)).await;
        let state = state.map(|s| s.0).unwrap_or_default();
        Ok(Known { role: role?, name: name.unwrap_or_default(), state, children: None })
    }

    /// An object and what it holds, asking only for what `items` lacks.
    pub async fn known(&self, n: &Node, items: &Items) -> Result<(Known, Vec<Node>)> {
        let held = |listed: Option<Vec<Node>>| async move {
            match listed {
                Some(children) => children,
                None => self.children(n).await.unwrap_or_default(),
            }
        };
        Ok(match items.get(n) {
            Some(known) => (known.clone(), held(known.children.clone()).await),
            None => {
                let (known, children) = join(self.facts(n), held(None)).await;
                (known?, children)
            }
        })
    }

    /// An object's role and what it holds, asking only for what `items` lacks.
    pub async fn roles(&self, n: &Node, items: &Items) -> (Option<u32>, Vec<Node>) {
        let known = items.get(n);
        let role = async {
            match known {
                Some(k) => Some(k.role),
                None => self.role(n).await.ok(),
            }
        };
        let children = async {
            match known.and_then(|k| k.children.clone()) {
                Some(children) => children,
                None => self.children(n).await.unwrap_or_default(),
            }
        };
        join(role, children).await
    }

    /// One control: its role, whether the application says it is on the screen,
    /// and what it is.
    pub async fn element(&self, n: &Node, window: u64, pid: u32) -> Result<(u32, bool, Element)> {
        let (known, place) = join(self.facts(n), self.extents(n)).await;
        let known = known?;
        // A widget that is destroyed can go on answering for a while.
        if State(known.state.clone()).has(DEFUNCT) {
            return Err(anyhow!("that control is gone"));
        }
        Ok(control(n, window, pid, known, place.unwrap_or_default()))
    }

    /// Where each control is. Asked one at a time until the application has
    /// shown which coordinates it keeps, then all at once.
    async fn places(&self, nodes: &[&Node]) -> Vec<(i32, i32, i32, i32)> {
        let mut out = Vec::with_capacity(nodes.len());
        while let Some(n) = nodes.get(out.len()) {
            let place = self.extents(n).await;
            let shown = place.as_ref().map_or(true, |p| (p.0, p.1) != (0, 0));
            out.push(place.unwrap_or_default());
            if shown {
                break;
            }
        }
        let rest = join_all(nodes[out.len()..].iter().map(|n| self.extents(n))).await;
        out.extend(rest.into_iter().map(Result::unwrap_or_default));
        out
    }

    /// Breadth first, each level asked at once, so a walk costs its depth in
    /// round trips and not its size; what `items` already says is not asked at
    /// all. Each control carries the names of what holds it. Only what is on the
    /// screen is gone into, unless `all`; `depth` is how far `top` is under its
    /// frame, whose first levels are always read. Only `top` and what is on the
    /// screen are asked where they are.
    #[allow(clippy::too_many_arguments)]
    pub async fn walk(
        &self,
        top: Node,
        within: Vec<String>,
        depth: usize,
        window: u64,
        pid: u32,
        all: bool,
        items: &Items,
    ) -> Vec<Found> {
        let (mut met, mut seen) = (Vec::new(), HashSet::new());
        let mut level: Vec<(Node, Vec<String>)> = vec![(top, within)];
        for depth in depth..DEPTH {
            level.retain(|(n, _)| seen.insert(n.clone()));
            level.truncate(NODES.saturating_sub(met.len()));
            if level.is_empty() {
                break;
            }
            let read = join_all(
                level.iter().map(|(n, within)| async move { (n.clone(), within.clone(), self.known(n, items).await) }),
            )
            .await;
            level = Vec::new();
            for (node, within, read) in read {
                let Ok((known, children)) = read else { continue };
                if known.has(DEFUNCT) {
                    continue;
                }
                let open = all || known.has(SHOWING) || depth < 2;
                if open && kind(known.role) != Role::Terminal {
                    let mut inner = within.clone();
                    if holds(known.role) && !known.name.is_empty() {
                        inner.push(known.name.clone());
                    }
                    level.extend(children.iter().map(|c| (c.clone(), inner.clone())));
                }
                let children = if open { children } else { Vec::new() };
                met.push(Met { node, within, known, children });
            }
        }
        let placed = |at: usize, m: &Met| at == 0 || m.known.has(SHOWING);
        let asked: Vec<&Node> = met.iter().enumerate().filter(|(at, m)| placed(*at, m)).map(|(_, m)| &m.node).collect();
        let mut places = self.places(&asked).await.into_iter();
        met.into_iter()
            .enumerate()
            .map(|(at, m)| {
                let place = if placed(at, &m) { places.next().unwrap_or_default() } else { Default::default() };
                let Met { node, within, known, children } = m;
                let (role, shown, mut element) = control(&node, window, pid, known, place);
                element.within = within;
                Found { node, role, shown, element, children }
            })
            .collect()
    }

    pub async fn string(&self, n: &Node, tail: usize) -> Result<String> {
        let count: i32 = self.read(n, TEXT, "CharacterCount").await?;
        let from = count.saturating_sub(i32::try_from(tail).unwrap_or(i32::MAX)).max(0);
        self.call(n, TEXT, "GetText", &(from, count)).await
    }
}

/// What a control is, from what was said of it and where it is.
fn control(n: &Node, window: u64, pid: u32, known: Known, place: (i32, i32, i32, i32)) -> (u32, bool, Element) {
    let (role, state) = (known.role, State(known.state));
    let (x, y, w, h) = place;
    let element = Element {
        id: n.id(),
        role: kind(role),
        name: known.name,
        value: None,
        rect: Rect { x, y, w, h },
        window,
        pid,
        enabled: state.has(SENSITIVE) || state.has(ENABLED),
        focused: state.has(FOCUSED),
        showing: state.has(SHOWING) && w > 0 && h > 0,
        secret: role == PASSWORD,
        on: state.on(role),
        within: Vec::new(),
    };
    (role, state.has(SHOWING), element)
}

/// Roles whose name says where the controls inside them are: groups, rows,
/// lists, tables, forms, dialogs, tool bars, menus.
pub(super) fn holds(role: u32) -> bool {
    matches!(role, 16 | 20 | 31 | 32 | 33 | 37 | 39 | 41 | 55 | 63 | 65 | 85 | 87 | 90 | 91 | 99 | 109 | 110)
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn only_two_state_controls_are_on_or_off() {
        let set = |bits: &[u32]| {
            let mut w = vec![0u32; 2];
            bits.iter().for_each(|b| w[(b / 32) as usize] |= 1 << (b % 32));
            State(w)
        };
        assert_eq!(set(&[]).on(43), None);
        assert_eq!(set(&[]).on(7), Some(false));
        assert_eq!(set(&[CHECKED]).on(8), Some(true));
        assert_eq!(set(&[PRESSED]).on(62), Some(true));
        assert_eq!(set(&[CHECKABLE, CHECKED]).on(35), Some(true));
        assert_eq!(set(&[CHECKED, INDETERMINATE]).on(7), None);
    }
}
