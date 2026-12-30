//! The commands in a window's menus without opening one: from the menu the
//! application exports on the session bus (`com.canonical.dbusmenu`, or GTK's
//! `org.gtk.Menus`), else from its accessibility tree.

use super::a11y::{self, hashed, Node};
use crate::{Element, Rect, Role};
use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const DBUSMENU: &str = "com.canonical.dbusmenu";
const MENUS: &str = "org.gtk.Menus";
const ACTIONS: &str = "org.gtk.Actions";
const DEPTH: usize = 12;

/// One entry of a `com.canonical.dbusmenu` layout: its id, properties and entries.
type Raw = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

/// What an id stands for, and so how it is pressed.
#[derive(Clone, Debug)]
pub(super) enum Handle {
    /// A control, and what its application's places are off by.
    Node(Node, (i32, i32)),
    Item {
        bus: String,
        path: String,
        item: i32,
    },
    Action {
        bus: String,
        path: String,
        name: String,
        target: Option<std::sync::Arc<OwnedValue>>,
    },
}

/// Where a window says its menus are.
#[derive(Default)]
pub(super) struct Exports {
    /// Service and object path of a `com.canonical.dbusmenu`.
    pub bar: Option<(String, String)>,
    /// GTK's bus name, menu bar path, application path and window path.
    pub gtk: Option<[String; 4]>,
}

fn command(window: u64, pid: u32, id: u64, name: String, on: Option<bool>, radio: bool, within: &[String]) -> Element {
    Element {
        id,
        role: match on {
            Some(_) if radio => Role::Radio,
            Some(_) => Role::Check,
            None => Role::Item,
        },
        name,
        value: None,
        rect: Rect::default(),
        window,
        pid,
        enabled: true,
        focused: false,
        showing: false,
        secret: false,
        on,
        within: within.to_vec(),
    }
}

/// A menu label without the marks that underline its keyboard letter.
fn plain(label: &str) -> String {
    let mut out = String::new();
    let mut chars = label.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '_' if chars.peek() == Some(&'_') => {
                chars.next();
                out.push('_');
            }
            '_' => {}
            c => out.push(c),
        }
    }
    out
}

type Found = Vec<(Handle, Element)>;

/// The exported menu, empty when the window exports none.
pub(super) async fn exported(session: &zbus::Connection, at: &Exports, window: u64, pid: u32) -> Result<Found> {
    let mut out = Vec::new();
    if let Some((bus, path)) = &at.bar {
        bar(session, bus, path, window, pid, &mut out).await?;
    }
    if out.is_empty() {
        if let Some(gtk) = &at.gtk {
            models(session, gtk, window, pid, &mut out).await?;
        }
    }
    Ok(out)
}

struct Layout {
    id: i32,
    props: HashMap<String, OwnedValue>,
    children: Vec<Layout>,
}

fn layout(value: &Value<'_>) -> Option<Layout> {
    match value {
        Value::Value(inner) => layout(inner),
        Value::Structure(s) => {
            let [Value::I32(id), Value::Dict(props), Value::Array(children)] = s.fields() else { return None };
            let props = HashMap::<String, OwnedValue>::try_from(props.try_clone().ok()?).ok()?;
            Some(Layout { id: *id, props, children: children.iter().filter_map(layout).collect() })
        }
        _ => None,
    }
}

async fn fetch(session: &zbus::Connection, to: (&str, &str)) -> Result<Layout> {
    let body = (0i32, -1i32, Vec::<&str>::new());
    let (_, root): (u32, Raw) = a11y::call(session, to, DBUSMENU, "GetLayout", &body).await?;
    Ok(Layout { id: root.0, props: root.1, children: root.2.iter().filter_map(|c| layout(c)).collect() })
}

fn text<'a>(props: &'a HashMap<String, OwnedValue>, name: &str) -> Option<&'a str> {
    props.get(name).and_then(|v| v.downcast_ref::<&str>().ok())
}

fn flag(props: &HashMap<String, OwnedValue>, name: &str) -> Option<bool> {
    props.get(name).and_then(|v| v.downcast_ref::<bool>().ok())
}

/// A submenu that fills itself only when it is about to be shown.
fn unfilled(at: &Layout, out: &mut Vec<i32>) {
    if text(&at.props, "children-display") == Some("submenu") && at.children.is_empty() {
        out.push(at.id);
    }
    at.children.iter().for_each(|c| unfilled(c, out));
}

async fn bar(session: &zbus::Connection, bus: &str, path: &str, window: u64, pid: u32, out: &mut Found) -> Result<()> {
    let to = (bus, path);
    let mut root = fetch(session, to).await?;
    let mut empty = Vec::new();
    unfilled(&root, &mut empty);
    if !empty.is_empty() {
        for id in empty {
            // Asks the application to fill it; nothing is shown.
            let _ = a11y::call::<_, bool>(session, to, DBUSMENU, "AboutToShow", &(id,)).await;
        }
        root = fetch(session, to).await?;
    }
    let mut stack = vec![(root, Vec::<String>::new(), true, 0)];
    while let Some((at, within, enabled, depth)) = stack.pop() {
        if flag(&at.props, "visible") == Some(false) || text(&at.props, "type") == Some("separator") {
            continue;
        }
        let name = plain(text(&at.props, "label").unwrap_or_default());
        let enabled = enabled && flag(&at.props, "enabled") != Some(false);
        if !at.children.is_empty() && depth < DEPTH {
            let mut inner = within;
            if !name.is_empty() {
                inner.push(name);
            }
            stack.extend(at.children.into_iter().rev().map(|c| (c, inner.clone(), enabled, depth + 1)));
        } else if !name.is_empty() && at.id != 0 && text(&at.props, "children-display") != Some("submenu") {
            let toggle = text(&at.props, "toggle-type").unwrap_or_default();
            let state = at.props.get("toggle-state").and_then(|v| v.downcast_ref::<i32>().ok());
            let on = match state {
                Some(s @ (0 | 1)) if !toggle.is_empty() => Some(s == 1),
                _ => None,
            };
            let id = hashed(&(bus, path, at.id));
            let mut element = command(window, pid, id, name, on, toggle == "radio", &within);
            element.enabled = enabled;
            out.push((Handle::Item { bus: bus.into(), path: path.into(), item: at.id }, element));
        }
    }
    Ok(())
}

type Items = Vec<HashMap<String, OwnedValue>>;
type Described = HashMap<String, (bool, zbus::zvariant::Signature, Vec<OwnedValue>)>;

fn link(item: &HashMap<String, OwnedValue>, name: &str) -> Option<(u32, u32)> {
    item.get(name).and_then(|v| <(u32, u32)>::try_from(v.try_clone().ok()?).ok())
}

async fn models(session: &zbus::Connection, gtk: &[String; 4], window: u64, pid: u32, out: &mut Found) -> Result<()> {
    let [bus, bar, app, own] = gtk;
    let mut menus: HashMap<(u32, u32), Items> = HashMap::new();
    let (mut asked, mut want) = (HashSet::new(), vec![0u32]);
    for _ in 0..DEPTH {
        want.retain(|g| asked.insert(*g));
        if want.is_empty() {
            break;
        }
        let got: Vec<(u32, u32, Items)> = a11y::call(session, (bus, bar), MENUS, "Start", &(&want,)).await?;
        want.clear();
        for (group, menu, items) in got {
            want.extend(items.iter().flat_map(|i| [link(i, ":section"), link(i, ":submenu")]).flatten().map(|l| l.0));
            menus.insert((group, menu), items);
        }
    }
    let ended: Vec<u32> = asked.into_iter().collect();
    a11y::call::<_, ()>(session, (bus, bar), MENUS, "End", &(&ended,)).await?;
    let mut actions: HashMap<&str, (&String, Described)> = HashMap::new();
    for (prefix, path) in [("app", app), ("win", own), ("unity", bar)] {
        if path.is_empty() {
            continue;
        }
        if let Ok(list) = a11y::call::<_, Described>(session, (bus, path), ACTIONS, "DescribeAll", &()).await {
            actions.insert(prefix, (path, list));
        }
    }
    let mut stack: Vec<((u32, u32), Vec<String>, usize)> = vec![((0, 0), Vec::new(), 0)];
    let mut seen = HashSet::new();
    while let Some((at, within, depth)) = stack.pop() {
        if depth > DEPTH || !seen.insert(at) {
            continue;
        }
        let mut deeper = Vec::new();
        for item in menus.get(&at).into_iter().flatten() {
            let name = plain(text(item, "label").unwrap_or_default());
            let mut inner = within.clone();
            if !name.is_empty() {
                inner.push(name.clone());
            }
            if let Some(next) = link(item, ":section") {
                deeper.push((next, inner, depth + 1));
                continue;
            }
            if let Some(next) = link(item, ":submenu") {
                deeper.push((next, inner, depth + 1));
                continue;
            }
            let Some((prefix, action)) = text(item, "action").and_then(|a| a.split_once('.')) else { continue };
            let Some((path, list)) = actions.get(prefix) else { continue };
            let Some((enabled, _, state)) = list.get(action) else { continue };
            let target = item.get("target").and_then(|v| v.try_clone().ok());
            let held = state.first();
            let on = match (&target, held) {
                (Some(t), Some(s)) => Some(**t == **s),
                (None, Some(s)) => s.downcast_ref::<bool>().ok(),
                _ => None,
            };
            let id = hashed(&(bus, path.as_str(), action, format!("{target:?}")));
            let mut element = command(window, pid, id, name, on, target.is_some(), &within);
            element.enabled = *enabled;
            let handle = Handle::Action {
                bus: bus.clone(),
                path: (*path).clone(),
                name: action.to_owned(),
                target: target.map(std::sync::Arc::new),
            };
            out.push((handle, element));
        }
        stack.extend(deeper.into_iter().rev());
    }
    Ok(())
}

/// Runs an exported command.
pub(super) async fn press(session: &zbus::Connection, handle: &Handle) -> Result<()> {
    // An error reply is a refusal; any other failure may follow delivery.
    let sent = |done: Result<()>| {
        done.map_err(|e| {
            let refused = matches!(e.downcast_ref(), Some(zbus::Error::MethodError(..)));
            if refused {
                e
            } else {
                e.context(crate::Unsure)
            }
        })
    };
    match handle {
        Handle::Item { bus, path, item } => {
            let body = (*item, "clicked", Value::from(0i32), 0u32);
            sent(a11y::call(session, (bus, path), DBUSMENU, "Event", &body).await)
        }
        Handle::Action { bus, path, name, target } => {
            let target: Vec<Value<'_>> = match target {
                Some(t) => vec![(***t).try_clone()?],
                None => Vec::new(),
            };
            let body = (name.as_str(), target, HashMap::<&str, Value<'_>>::new());
            sent(a11y::call(session, (bus, path), ACTIONS, "Activate", &body).await)
        }
        Handle::Node(..) => bail!("not an exported command"),
    }
}

/// The registrar Unity and Plasma keep, when one runs.
pub(super) async fn registered(session: &zbus::Connection, window: u32) -> Option<(String, String)> {
    let to = ("com.canonical.AppMenu.Registrar", "/com/canonical/AppMenu/Registrar");
    let (bus, path): (String, OwnedObjectPath) =
        a11y::call(session, to, "com.canonical.AppMenu.Registrar", "GetMenuForWindow", &(window,)).await.ok()?;
    (!bus.is_empty()).then(|| (bus, path.to_string()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn labels_lose_their_underlines() {
        assert_eq!(super::plain("_New Tab"), "New Tab");
        assert_eq!(super::plain("a__b"), "a_b");
    }
}
