//! An application on a bus of two ends, which writes down every call it gets.

use super::a11y::{Bus, Node, Row, ITEMS};
use std::sync::{Arc, Mutex};
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

const APP: &str = ":1.1";

/// One object: where it hangs, what it is, and where it is in its window.
#[derive(Clone, Copy)]
pub(super) struct Spec {
    pub path: &'static str,
    pub role: u32,
    pub name: &'static str,
    pub showing: bool,
    pub defunct: bool,
    pub at: (i32, i32, i32, i32),
    pub parent: &'static str,
    pub busy: bool,
    /// The one attribute it has, as (name, value).
    pub attribute: (&'static str, &'static str),
    pub description: &'static str,
    /// Where a scroll bar stands, between 0 and 100.
    pub value: Option<f64>,
}

/// What the application answers `GetItems` with.
pub(super) enum Cache {
    Whole,
    Without(&'static str),
    Absent,
}

/// Every call, as (method, path).
#[derive(Clone, Default)]
pub(super) struct Log(Arc<Mutex<Vec<(&'static str, &'static str)>>>);

impl Log {
    fn note(&self, method: &'static str, path: &'static str) {
        self.0.lock().unwrap().push((method, path));
    }

    pub fn of(&self, method: &str) -> usize {
        self.0.lock().unwrap().iter().filter(|c| c.0 == method).count()
    }

    pub fn on(&self, method: &str, path: &str) -> usize {
        self.0.lock().unwrap().iter().filter(|c| **c == (method, path)).count()
    }

    pub fn all(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

fn path(p: &str) -> OwnedObjectPath {
    ObjectPath::try_from(p).unwrap().into()
}

fn state(spec: &Spec) -> Vec<u32> {
    // Sensitive, and showing, busy or destroyed where it is.
    let busy = u32::from(spec.busy) << 3;
    vec![1 << 24 | u32::from(spec.showing) << 25 | u32::from(spec.defunct) << 6 | busy, 0]
}

pub(super) fn node(p: &str) -> Node {
    Node { bus: APP.into(), path: p.into() }
}

struct Object {
    spec: Spec,
    children: Vec<&'static str>,
    log: Log,
}

#[zbus::interface(name = "org.a11y.atspi.Accessible")]
impl Object {
    #[zbus(property)]
    fn name(&self) -> String {
        self.log.note("Name", self.spec.path);
        self.spec.name.into()
    }
    #[zbus(property)]
    fn description(&self) -> String {
        self.log.note("Description", self.spec.path);
        self.spec.description.into()
    }
    fn get_attributes(&self) -> std::collections::HashMap<String, String> {
        self.log.note("GetAttributes", self.spec.path);
        [(self.spec.attribute.0.to_owned(), self.spec.attribute.1.to_owned())].into()
    }
    fn get_role(&self) -> u32 {
        self.log.note("GetRole", self.spec.path);
        self.spec.role
    }
    fn get_state(&self) -> Vec<u32> {
        self.log.note("GetState", self.spec.path);
        state(&self.spec)
    }
    fn get_children(&self) -> Vec<(String, OwnedObjectPath)> {
        self.log.note("GetChildren", self.spec.path);
        self.children.iter().map(|c| (APP.to_owned(), path(c))).collect()
    }
}

/// `local` is a toolkit that is never told where its window is.
struct Component {
    spec: Spec,
    local: bool,
    log: Log,
}

#[zbus::interface(name = "org.a11y.atspi.Component")]
impl Component {
    fn get_extents(&self, coordinates: u32) -> (i32, i32, i32, i32) {
        self.log.note("GetExtents", self.spec.path);
        let (x, y, w, h) = self.spec.at;
        if self.local && coordinates == 0 {
            (0, 0, w, h)
        } else {
            (x, y, w, h)
        }
    }
}

struct Bar(f64);

#[zbus::interface(name = "org.a11y.atspi.Value")]
impl Bar {
    #[zbus(property)]
    fn current_value(&self) -> f64 {
        self.0
    }
    #[zbus(property)]
    fn minimum_value(&self) -> f64 {
        0.0
    }
    #[zbus(property)]
    fn maximum_value(&self) -> f64 {
        100.0
    }
}

/// A control whose action never replies in time.
pub(super) struct Silent;

#[zbus::interface(name = "org.a11y.atspi.Action")]
impl Silent {
    #[zbus(property)]
    fn n_actions(&self) -> i32 {
        1
    }
    async fn do_action(&self, _index: i32) -> bool {
        async_io::Timer::after(std::time::Duration::from_secs(5)).await;
        true
    }
}

/// An exported command that never replies in time.
pub(super) struct Mute;

#[zbus::interface(name = "org.gtk.Actions")]
impl Mute {
    async fn activate(
        &self,
        _name: String,
        _target: Vec<zbus::zvariant::OwnedValue>,
        _data: std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
    ) {
        async_io::Timer::after(std::time::Duration::from_secs(5)).await;
    }
}

/// An application that never says what it holds in time.
pub(super) struct Still;

#[zbus::interface(name = "org.a11y.atspi.Accessible")]
impl Still {
    async fn get_children(&self) -> Vec<(String, OwnedObjectPath)> {
        async_io::Timer::after(std::time::Duration::from_secs(5)).await;
        Vec::new()
    }
}

struct Listing {
    rows: Vec<Row>,
    log: Log,
}

#[zbus::interface(name = "org.a11y.atspi.Cache")]
impl Listing {
    fn get_items(&self) -> Vec<Row> {
        self.log.note("GetItems", ITEMS);
        self.rows.clone()
    }
}

fn rows(specs: &[Spec], without: &str) -> Vec<Row> {
    let at = |p: &str| (APP.to_owned(), path(p));
    specs
        .iter()
        .filter(|s| s.path != without)
        .map(|s| {
            let index = specs.iter().filter(|o| o.parent == s.parent).position(|o| o.path == s.path).unwrap();
            let count = specs.iter().filter(|o| o.parent == s.path).count();
            (
                at(s.path),
                at("/root"),
                at(if s.parent.is_empty() { "/root" } else { s.parent }),
                index as i32,
                count as i32,
                Vec::new(),
                s.name.to_owned(),
                s.role,
                String::new(),
                state(s),
            )
        })
        .collect()
}

/// Serves `specs`. The first connection returned is the application's, to be
/// held for as long as it is asked.
pub(super) async fn app(specs: &[Spec], cache: Cache, local: bool) -> (zbus::Connection, Bus, Log) {
    use zbus::connection::Builder;
    let log = Log::default();
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut server = Builder::async_io_unix_stream(theirs).server(zbus::Guid::generate()).unwrap().p2p();
    for spec in specs {
        let children = specs.iter().filter(|s| s.parent == spec.path).map(|s| s.path).collect();
        let object = Object { spec: *spec, children, log: log.clone() };
        server = server.serve_at(spec.path, object).unwrap();
        if let Some(value) = spec.value {
            server = server.serve_at(spec.path, Bar(value)).unwrap();
        }
        server = server.serve_at(spec.path, Component { spec: *spec, local, log: log.clone() }).unwrap();
    }
    let listed = match cache {
        Cache::Whole => Some(rows(specs, "")),
        Cache::Without(p) => Some(rows(specs, p)),
        Cache::Absent => None,
    };
    if let Some(rows) = listed {
        server = server.serve_at(ITEMS, Listing { rows, log: log.clone() }).unwrap();
    }
    let client = Builder::async_io_unix_stream(ours).p2p();
    let (server, client) = futures_util::future::join(server.build(), client.build()).await;
    (server.unwrap(), Bus::over(client.unwrap()), log)
}

/// A window holding a tool bar of two buttons, and a hidden panel of one.
pub(super) fn window() -> Vec<Spec> {
    let spec = |path, role, name, showing, at, parent| Spec {
        path,
        role,
        name,
        showing,
        defunct: false,
        at,
        parent,
        busy: false,
        attribute: ("class", ""),
        description: "",
        value: None,
    };
    vec![
        spec("/frame", 23, "win", true, (5, 5, 400, 300), ""),
        spec("/bar", 63, "Tools", true, (5, 5, 400, 40), "/frame"),
        spec("/hidden", 39, "Away", false, (0, 0, 0, 0), "/frame"),
        spec("/open", 43, "Open", true, (15, 10, 80, 30), "/bar"),
        spec("/save", 43, "Save", true, (105, 10, 80, 30), "/bar"),
        spec("/gone", 43, "Gone", false, (0, 0, 0, 0), "/hidden"),
    ]
}
