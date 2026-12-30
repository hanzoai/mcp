//! The other computers of the organisation: watched as their seats push, and
//! asked by name. `computers` is every computer's list, this one first.

use super::{lock, Pilot, Shared};
use crate::{Caller, Computer, Event, Line};
use anyhow::{anyhow, Result};
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use tokio::runtime::Runtime;
use tokio::sync::mpsc::unbounded_channel;

/// The thread the circuits to other computers live on.
fn runtime() -> Result<&'static Runtime> {
    static RUNTIME: OnceLock<std::io::Result<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("fleet")
                .enable_io()
                .enable_time()
                .build()
        })
        .as_ref()
        .map_err(|e| anyhow!("no thread for other computers: {e}"))
}

/// This computer's name, without its domain.
pub(crate) fn here() -> String {
    let name = crate::terminals::host();
    name.split('.').next().unwrap_or_default().to_string()
}

impl Shared {
    /// Every computer as last heard, this one first.
    fn computers(&self) -> Vec<Computer> {
        let (terminals, seen) = {
            let state = lock(&self.state);
            (state.lines.clone(), crate::now())
        };
        let own = Computer {
            id: String::new(),
            computer: here(),
            here: true,
            reachable: true,
            seen,
            terminals,
            goals: Vec::new(),
        };
        std::iter::once(own)
            .chain(lock(&self.others).values().cloned())
            .collect()
    }

    pub(super) fn computed(&self) {
        if self.watching.get().is_some() {
            let computers = self.computers();
            self.publish(&Event::Computers { computers });
        }
    }
}

fn heard(far: hanzo_fleet::Computer) -> Computer {
    Computer {
        here: false,
        reachable: far.reachable,
        seen: far.seen,
        // A line of a newer seat that this one cannot read is left out.
        terminals: far
            .terminals
            .into_iter()
            .filter_map(|v| serde_json::from_value::<Line>(v).ok())
            .collect(),
        goals: far.goals,
        id: far.id.into(),
        computer: far.computer,
    }
}

impl Pilot {
    /// Every computer's terminals, agents and goals. The first call begins
    /// watching the others; `Event::Computers` then says each change.
    pub fn computers(&self) -> Vec<Computer> {
        self.shared.watching.get_or_init(|| self.watch_others());
        self.shared.computers()
    }

    fn watch_others(&self) {
        let shared = Arc::downgrade(&self.shared);
        let Ok(runtime) = runtime() else {
            return;
        };
        let (to, mut from) = unbounded_channel();
        runtime.spawn(async move {
            if let Err(e) = hanzo_fleet::watch(&here(), to).await {
                if let Some(shared) = shared.upgrade() {
                    shared.publish(&Event::Paused {
                        reason: format!("the other computers cannot be listed: {e:#}"),
                    });
                }
            }
        });
        let shared = Arc::downgrade(&self.shared);
        runtime.spawn(async move {
            while let Some(far) = from.recv().await {
                let Some(shared) = shared.upgrade() else {
                    break;
                };
                let far = heard(far);
                lock(&shared.others).insert(far.id.clone(), far);
                shared.computed();
            }
        });
    }

    /// `action` done by the seat of another computer, which holds `by` to what
    /// `by` may do. Not to be called on an async thread.
    pub fn ask_computer(
        &self,
        by: &Caller,
        computer: &str,
        action: &str,
        args: &Value,
    ) -> Result<Value> {
        let caller = match by {
            Caller::Person => hanzo_fleet::Caller::Person,
            _ => hanzo_fleet::Caller::Agent,
        };
        runtime()?.block_on(hanzo_fleet::ask(caller, computer, action, args))
    }
}
