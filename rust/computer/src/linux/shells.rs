//! Every terminal on the desktop, kept current by events. Each application is
//! read by its own task, so one that is slow holds up nobody else: the first
//! sight of an application walks it, after that only what it says changed is
//! read again.

use super::a11y::{Bus, Items, Node, ACCESSIBLE, FRAME, TERMINAL};
use crate::Element;
use futures_util::future::{join3, join_all};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const NODES: usize = 4000;
const DEPTH: usize = 40;
/// The most a first sight of an application is waited for. It is finished in
/// the background and shows up in a later call.
const FIRST: Duration = Duration::from_millis(1000);
/// One that has not answered at all by now may never: it is not waited for.
const MUTE: Duration = Duration::from_millis(250);
/// The most a re-read of what changed is waited for.
const AGAIN: Duration = Duration::from_millis(100);
/// An application that told of nothing is walked again after this, unwaited.
const OLD: Duration = Duration::from_secs(60);
/// The same, when nothing can be heard at all.
const DEAF: Duration = Duration::from_secs(5);
/// More new branches than this and the whole application is walked instead.
const ADDED: usize = 64;

#[derive(Clone)]
pub(super) struct Shell {
    pub node: Node,
    frame: Node,
    pub element: Element,
    pub frame_element: Element,
}

#[derive(Default)]
struct App {
    pid: u32,
    found: Vec<Shell>,
    walked: Option<Instant>,
    /// When the walk that is running began.
    started: Option<Instant>,
    busy: bool,
    /// It has answered once.
    heard: bool,
    stale: bool,
    added: Vec<Node>,
    /// The walk that is running, so its end can be waited for.
    round: u64,
    done: u64,
}

#[derive(Default)]
pub(super) struct Shells {
    apps: Mutex<HashMap<String, App>>,
    bell: Condvar,
}

enum Job {
    Walk,
    Read(Vec<Node>),
}

impl Shells {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, App>> {
        self.apps.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn added(&self, bus: &str, node: Node) {
        if let Some(app) = self.lock().get_mut(bus) {
            if app.added.len() >= ADDED {
                app.added.clear();
                app.walked = None;
            } else {
                app.added.push(node);
            }
        }
    }

    pub fn stale(&self, bus: &str) {
        if let Some(app) = self.lock().get_mut(bus) {
            app.stale = true;
        }
    }

    /// A window moved, so every terminal may be somewhere else.
    pub fn moved(&self) {
        self.lock().values_mut().for_each(|a| a.stale = true);
    }

    /// The terminals of these applications, as last heard of. `deaf` reads
    /// every one again, for when no events can be heard.
    pub fn list(self: &Arc<Self>, bus: &Bus, apps: &[Node], deaf: bool, wait: bool) -> Vec<Shell> {
        let mut jobs = Vec::new();
        let (mut waits, mut first) = (Vec::new(), false);
        {
            let mut all = self.lock();
            all.retain(|name, _| apps.iter().any(|a| a.bus == *name));
            for root in apps {
                let app = all.entry(root.bus.clone()).or_default();
                if app.busy {
                    // A first sight just begun is waited for too.
                    if app.walked.is_none() && app.started.is_some_and(|t| t.elapsed() < FIRST) {
                        waits.push((root.bus.clone(), app.round));
                        first = true;
                    }
                    continue;
                }
                let never = app.walked.is_none();
                let old = app.walked.is_some_and(|t| t.elapsed() > if deaf { DEAF } else { OLD });
                let job = if never || old {
                    app.added.clear();
                    Job::Walk
                } else if !app.added.is_empty() {
                    Job::Read(std::mem::take(&mut app.added))
                } else if (app.stale || deaf) && !app.found.is_empty() {
                    Job::Read(Vec::new())
                } else {
                    continue;
                };
                app.busy = true;
                app.started = Some(Instant::now());
                app.stale = false;
                app.round += 1;
                if !old {
                    waits.push((root.bus.clone(), app.round));
                    first |= never;
                }
                jobs.push((root.clone(), job));
            }
        }
        for (root, job) in jobs {
            let (me, bus) = (self.clone(), bus.clone());
            let executor = bus.0.executor().clone();
            executor.spawn(async move { me.run(&bus, root, job).await }, "terminals").detach();
        }
        if !wait {
            return Vec::new();
        }
        let start = Instant::now();
        let mut all = self.lock();
        loop {
            let waited = start.elapsed();
            waits.retain(|(name, round)| {
                all.get(name).is_some_and(|a| a.done < *round && (a.heard || waited < MUTE))
            });
            let silent = waits.iter().any(|(name, _)| all.get(name).is_some_and(|a| !a.heard));
            let most = match (first, silent) {
                (true, true) => MUTE,
                (true, false) => FIRST,
                (false, _) => AGAIN,
            };
            let left = most.saturating_sub(waited);
            if waits.is_empty() || left.is_zero() {
                break;
            }
            all = self.bell.wait_timeout(all, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        all.values().flat_map(|a| a.found.iter().cloned()).collect()
    }

    async fn run(&self, bus: &Bus, root: Node, job: Job) {
        let (walk, known, pid) = {
            let mut all = self.lock();
            let Some(app) = all.get_mut(&root.bus) else { return };
            let known: Vec<(Node, Node)> = app.found.iter().map(|s| (s.node.clone(), s.frame.clone())).collect();
            (matches!(job, Job::Walk), known, app.pid)
        };
        let pid = if pid == 0 { bus.pid(&root.bus).await } else { pid };
        let pairs = match job {
            Job::Walk => {
                let frames = bus.children(&root).await.unwrap_or_default();
                if let Some(app) = self.lock().get_mut(&root.bus) {
                    app.heard = true;
                }
                let items = bus.items(&root.bus).await;
                let found = join_all(frames.iter().map(|f| terminals(bus, f.clone(), &items))).await;
                frames.into_iter().zip(found).flat_map(|(f, t)| t.into_iter().map(move |t| (t, f.clone()))).collect()
            }
            Job::Read(added) => {
                let items = Items::new();
                let new = join_all(added.into_iter().map(|a| terminals(bus, a, &items))).await;
                let new: Vec<Node> = new.into_iter().flatten().filter(|n| !known.iter().any(|k| k.0 == *n)).collect();
                let framed = join_all(new.into_iter().map(|n| async move {
                    let frame = frame_of(bus, &n).await?;
                    Some((n, frame))
                }))
                .await;
                // A closed tab's widget can still answer; only its place in
                // the window says it is gone.
                let held = join_all(known.into_iter().map(|(n, frame)| async move {
                    (frame_of(bus, &n).await.as_ref() == Some(&frame)).then_some((n, frame))
                }))
                .await;
                held.into_iter().chain(framed).flatten().collect::<Vec<_>>()
            }
        };
        let mut seen = HashSet::new();
        let found =
            join_all(pairs.into_iter().filter(|(n, _)| seen.insert(n.clone())).map(|(node, frame)| async move {
                let (element, title, outer) = join3(
                    bus.element(&node, 0, pid),
                    bus.read::<String>(&node, ACCESSIBLE, "Description"),
                    bus.element(&frame, 0, pid),
                )
                .await;
                let (role, _, mut element) = element.ok()?;
                let (_, _, frame_element) = outer.ok()?;
                if role != TERMINAL {
                    return None;
                }
                // The tab's own title; every widget is named "Terminal".
                if let Some(t) = title.ok().filter(|t| !t.is_empty()) {
                    element.name = t;
                }
                Some(Shell { node, frame, element, frame_element })
            }))
            .await;
        let mut all = self.lock();
        if let Some(app) = all.get_mut(&root.bus) {
            app.pid = pid;
            app.found = found.into_iter().flatten().collect();
            if walk {
                app.walked = Some(Instant::now());
            }
            app.busy = false;
            app.done = app.round;
        }
        self.bell.notify_all();
    }
}

/// The terminals at and under `top`. Only what `items` lacks is asked.
async fn terminals(bus: &Bus, top: Node, items: &Items) -> Vec<Node> {
    let (mut out, mut seen) = (Vec::new(), HashSet::new());
    let mut level = vec![top];
    for _ in 0..DEPTH {
        level.retain(|n| seen.insert(n.clone()));
        level.truncate(NODES.saturating_sub(seen.len()).max(1));
        if level.is_empty() || seen.len() >= NODES {
            break;
        }
        let read = join_all(level.iter().map(|n| async move { (n.clone(), bus.roles(n, items).await) })).await;
        level = Vec::new();
        for (node, (role, children)) in read {
            match role {
                Some(TERMINAL) => out.push(node),
                Some(_) => level.extend(children),
                None => {}
            }
        }
    }
    out
}

async fn frame_of(bus: &Bus, node: &Node) -> Option<Node> {
    let mut at = node.clone();
    for _ in 0..DEPTH {
        at = bus.parent(&at).await.ok()?;
        if bus.role(&at).await.ok()? == FRAME {
            return Some(at);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::fake::{self, Cache};
    use super::*;

    #[test]
    fn terminals_are_found_from_one_call() {
        async_io::block_on(async {
            let mut specs = fake::window();
            specs[5].role = TERMINAL;
            let (_app, bus, log) = fake::app(&specs, Cache::Whole, false).await;
            let items = bus.items(":1.1").await;
            let found = terminals(&bus, fake::node("/frame"), &items).await;
            assert_eq!(found, [fake::node("/gone")]);
            assert_eq!(log.all(), 1);
        });
    }

    #[test]
    fn an_application_that_never_answers_is_not_waited_out() {
        async_io::block_on(async {
            let (app, bus, _log) = fake::app(&fake::window(), Cache::Whole, false).await;
            app.object_server().at("/still", fake::Still).await.unwrap();
            let start = Instant::now();
            Arc::new(Shells::default()).list(&bus, &[fake::node("/still")], false, true);
            assert!(start.elapsed() < FIRST);
        });
    }
}
