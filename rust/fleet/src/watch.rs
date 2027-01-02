//! Following other computers: for each, a circuit that asks once for its list
//! and goals and then only listens. A computer that says nothing for longer
//! than its seat is ever silent is unreachable, with when it was last heard.

use crate::device::rows;
use crate::door::{devices, token, Link};
use crate::{encode, Caller, Id};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::UnboundedSender;
use zapd::frame::{self, Frame};

/// A seat with nothing to say says so this often.
pub const ALIVE: Duration = Duration::from_secs(5);
/// Silence longer than this is a computer that has gone.
pub(crate) const SILENT: Duration = Duration::from_secs(16);
/// The longest wait before a gone computer is dialled again.
const AGAIN: Duration = Duration::from_secs(30);
/// What is asked once on each circuit, in order.
const ASKED: [&str; 3] = ["events", "terminals", "goals"];

/// One computer as last heard.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Computer {
    /// The cloud's id: two computers may share a name.
    pub id: Id,
    pub computer: String,
    pub reachable: bool,
    /// Unix seconds it was last heard; 0 for never.
    pub seen: u64,
    pub terminals: Vec<Value>,
    pub goals: Vec<Value>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Puts a goal in its place, by id.
fn merge(goals: &mut Vec<Value>, goal: Value) {
    match goals.iter_mut().find(|g| g["id"] == goal["id"]) {
        Some(held) => *held = goal,
        None => goals.insert(0, goal),
    }
}

/// Takes one frame into `computer`. True when it changed.
fn take(computer: &mut Computer, asked: &mut VecDeque<&str>, f: &Frame) -> bool {
    let before = computer.clone();
    computer.reachable = true;
    match f.typ {
        frame::RESPONSE => {
            let what = asked.pop_front();
            let Ok(mut envelope) = serde_json::from_slice::<Value>(&f.payload) else {
                return false;
            };
            if let Value::Array(data) = envelope["data"].take() {
                match what {
                    Some("terminals") => computer.terminals = data,
                    Some("goals") => computer.goals = data,
                    _ => {}
                }
            }
        }
        frame::EVENT => {
            let Ok(mut event) = serde_json::from_slice::<Value>(&f.payload) else {
                return false;
            };
            match event["event"].as_str() {
                Some("lines") => {
                    if let Value::Array(lines) = event["lines"].take() {
                        computer.terminals = lines;
                    }
                }
                Some("goal") => merge(&mut computer.goals, event["goal"].take()),
                _ => {}
            }
        }
        _ => return false,
    }
    let changed = *computer != before;
    computer.seen = now();
    changed
}

/// Listens on one open stream until it closes or falls silent. Each change is
/// sent on `to`; false when nobody takes them any more.
async fn listen<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    computer: &mut Computer,
    to: &UnboundedSender<Computer>,
    silent: Duration,
) -> Result<bool> {
    for action in ASKED {
        let request = Frame::new(
            frame::ROUTE,
            format!("agent/p{}", std::process::id()),
            "desktop/computer",
            encode(action, &[("args".into(), json!({}).to_string())]),
        );
        stream.write_all(&request.encode()).await?;
    }
    stream.flush().await?;
    let mut asked: VecDeque<&str> = ASKED.into();
    // A frame read is never dropped half way: the timeout ends the circuit.
    while let Ok(read) = tokio::time::timeout(silent, Frame::read(&mut *stream)).await {
        let Some(f) = read? else {
            break;
        };
        if take(computer, &mut asked, &f) && to.send(computer.clone()).is_err() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Follows one computer for as long as `to` is taken from. `open` dials it; a
/// dial that fails or a circuit that ends marks it unreachable.
pub async fn follow<S, F>(
    mut computer: Computer,
    mut open: impl FnMut() -> F,
    to: UnboundedSender<Computer>,
    silent: Duration,
) where
    S: AsyncRead + AsyncWrite + Unpin,
    F: std::future::Future<Output = Result<S>>,
{
    if to.send(computer.clone()).is_err() {
        return;
    }
    let mut wait = Duration::from_millis(200);
    while !to.is_closed() {
        if let Ok(mut stream) = open().await {
            match listen(&mut stream, &mut computer, &to, silent).await {
                Ok(false) => return,
                _ if computer.reachable => wait = Duration::from_millis(200),
                _ => {}
            }
        }
        if std::mem::take(&mut computer.reachable) && to.send(computer.clone()).is_err() {
            return;
        }
        tokio::select! {
            _ = to.closed() => return,
            _ = tokio::time::sleep(wait) => {}
        }
        wait = (wait * 2).min(AGAIN);
    }
}

/// Follows every linked computer of the organisation but `here`.
pub async fn watch(here: &str, to: UnboundedSender<Computer>) -> Result<()> {
    let others = rows(&devices(&token().await?).await?)
        .into_iter()
        .filter(|d| !d.name.eq_ignore_ascii_case(here));
    let mut circuits = tokio::task::JoinSet::new();
    for device in others {
        let to = to.clone();
        let link = std::sync::Arc::new(tokio::sync::Mutex::new(Link::new(Caller::Agent)));
        let far = device.id.as_str().to_string();
        let open = move || {
            let (link, far) = (link.clone(), far.clone());
            async move {
                let mut link = link.lock().await;
                link.ensure(&far).await?;
                // The tunnel stays with the link; the stream is listened to.
                link.stream
                    .take()
                    .ok_or_else(|| anyhow::anyhow!("no circuit"))
            }
        };
        let computer = Computer {
            id: device.id,
            computer: device.name,
            ..Computer::default()
        };
        circuits.spawn(follow(computer, open, to, SILENT));
    }
    while circuits.join_next().await.is_some() {}
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, DuplexStream};
    use tokio::sync::mpsc::unbounded_channel;

    /// A seat with `agents` in its list, which says one more thing when `more`
    /// is sent and hangs up when the sender is dropped.
    fn seat(agents: &[&str]) -> (DuplexStream, tokio::sync::mpsc::UnboundedSender<Value>) {
        let (near, mut far) = duplex(1 << 16);
        let lines: Vec<Value> = agents
            .iter()
            .map(|a| json!({"id": format!("p-1-{a}"), "program": a, "state": "working"}))
            .collect();
        let (more, mut events) = unbounded_channel::<Value>();
        tokio::spawn(async move {
            for what in ASKED {
                let f = Frame::read(&mut far).await.unwrap().unwrap();
                let data = match what {
                    "terminals" => json!(lines),
                    "goals" => json!([{"id": 1, "status": "active"}]),
                    _ => json!({}),
                };
                let envelope = json!({"ok": true, "data": data}).to_string();
                let reply = Frame::new(frame::RESPONSE, "", f.from, envelope.into_bytes());
                far.write_all(&reply.encode()).await.unwrap();
            }
            while let Some(event) = events.recv().await {
                let body = serde_json::to_vec(&event).unwrap();
                let pushed = Frame::new(frame::EVENT, "", "agent", body);
                far.write_all(&pushed.encode()).await.unwrap();
            }
        });
        (near, more)
    }

    fn named(computer: &str) -> Computer {
        Computer {
            computer: computer.into(),
            ..Computer::default()
        }
    }

    #[tokio::test]
    async fn three_computers_are_followed_and_one_that_goes_keeps_what_was_last_heard() {
        let (to, mut heard) = unbounded_channel();
        let mut mores = Vec::new();
        for (name, agents) in [
            ("node-a", ["claude", "codex"]),
            ("node-b", ["claude", "codex"]),
            ("node-c", ["agy", "opencode"]),
        ] {
            let (stream, more) = seat(&agents);
            mores.push((name, more));
            let mut once = Some(stream);
            let open = move || {
                let stream = once.take();
                async move { stream.ok_or_else(|| anyhow::anyhow!("gone")) }
            };
            tokio::spawn(follow(named(name), open, to.clone(), SILENT));
        }
        let mut all = std::collections::BTreeMap::new();
        let full = |c: &Computer| c.reachable && c.terminals.len() == 2 && c.goals.len() == 1;
        while all.values().filter(|c| full(c)).count() < 3 {
            let c: Computer = heard.recv().await.unwrap();
            all.insert(c.computer.clone(), c);
        }
        // The same names on two computers stay each on its own.
        assert_eq!(all["node-a"].terminals, all["node-b"].terminals);
        let asking = json!({"event": "lines", "lines": [{"id": "p-1-claude", "state": "asking"}]});
        mores[1].1.send(asking).unwrap();
        let c = heard.recv().await.unwrap();
        assert_eq!((c.computer.as_str(), c.terminals.len()), ("node-b", 1));
        assert_eq!(c.terminals[0]["state"], "asking");
        // node-a goes.
        mores.remove(0);
        let gone = heard.recv().await.unwrap();
        assert_eq!((gone.computer.as_str(), gone.reachable), ("node-a", false));
        assert!(gone.seen > 0 && gone.terminals.len() == 2);
    }

    #[tokio::test]
    async fn a_silent_computer_is_unreachable() {
        let (to, mut heard) = unbounded_channel();
        let (stream, _quiet) = seat(&["claude"]);
        let mut once = Some(stream);
        let open = move || {
            let stream = once.take();
            async move { stream.ok_or_else(|| anyhow::anyhow!("gone")) }
        };
        tokio::spawn(follow(named("ra"), open, to, Duration::from_millis(50)));
        let mut last = heard.recv().await.unwrap();
        while !last.reachable {
            last = heard.recv().await.unwrap();
        }
        while last.reachable {
            last = heard.recv().await.unwrap();
        }
        assert_eq!(last.terminals.len(), 1);
    }

    #[test]
    fn a_goal_is_updated_where_it_stands_and_a_new_one_comes_first() {
        let mut computer = named("ra");
        let mut asked: VecDeque<&str> = ASKED.into();
        let mut heard = |typ, body: Value| {
            let body = serde_json::to_vec(&body).unwrap();
            take(
                &mut computer,
                &mut asked,
                &Frame::new(typ, "", "agent", body),
            )
        };
        heard(frame::RESPONSE, json!({"ok": true, "data": {}}));
        heard(
            frame::RESPONSE,
            json!({"ok": true, "data": [{"id": "p-1"}]}),
        );
        heard(frame::RESPONSE, json!({"ok": true, "data": [{"id": 1}]}));
        let goal = |id, state| json!({"event": "goal", "goal": {"id": id, "state": state}});
        assert!(heard(frame::EVENT, goal(2, "working")));
        assert!(heard(frame::EVENT, goal(1, "done")));
        assert!(!heard(frame::EVENT, goal(1, "done")));
        // An answer nobody asked for changes no list.
        assert!(!heard(frame::RESPONSE, json!({"ok": true, "data": []})));
        assert_eq!(
            computer.goals,
            [
                json!({"id": 2, "state": "working"}),
                json!({"id": 1, "state": "done"})
            ]
        );
        assert_eq!(computer.terminals, [json!({"id": "p-1"})]);
    }

    #[tokio::test]
    async fn a_computer_that_comes_back_is_followed_again() {
        let (to, mut heard) = unbounded_channel();
        let (first, more) = seat(&["claude"]);
        let (second, _stays) = seat(&["codex"]);
        let mut seats = vec![second, first];
        let open = move || {
            let stream = seats.pop();
            async move { stream.ok_or_else(|| anyhow::anyhow!("gone")) }
        };
        tokio::spawn(follow(named("ra"), open, to, SILENT));
        let shows = |c: &Computer, program: &str| {
            c.reachable && c.terminals.first().is_some_and(|t| t["program"] == program)
        };
        while !shows(&heard.recv().await.unwrap(), "claude") {}
        drop(more);
        while heard.recv().await.unwrap().reachable {}
        while !shows(&heard.recv().await.unwrap(), "codex") {}
    }
}
