//! What Autopilot remembers, on this computer only: what happened, and what the
//! person usually answers.

mod key;
#[cfg(test)]
mod tests;

use crate::brain::Goal;
use crate::terminals::{clean, typed};
use crate::{Act, Event, State, Terminal};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Agreeing answers that make a habit.
pub const HABIT: u32 = 3;

/// One thing that happened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub id: u64,
    /// Unix seconds.
    pub at: u64,
    pub event: Event,
}

/// One line of a summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub at: u64,
    pub terminal: u64,
    pub program: String,
    pub cwd: Option<String>,
    /// The question it stopped at; empty when there was none.
    pub detail: String,
}

/// What happened while the person was away.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    /// Went from working to idle.
    pub finished: Vec<Item>,
    pub failed: Vec<Item>,
    /// Still waiting at a question.
    pub stuck: Vec<Item>,
    /// Questions that were answered, by whoever.
    pub answered: Vec<Item>,
    /// Steps Autopilot ran, and how many of them failed.
    pub ran: u32,
    pub errors: u32,
}

/// An answer the person has given to one kind of question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Habit {
    pub id: u64,
    pub program: String,
    pub cwd: String,
    /// The question, normalised.
    pub question: String,
    pub answer: String,
    pub times: u32,
    pub last: u64,
    /// Given often enough to be used.
    pub formed: bool,
}

/// What a terminal was last logged as.
#[derive(Clone, PartialEq, Eq)]
struct Last {
    state: State,
    program: String,
    question: Option<String>,
}

pub struct Store {
    db: Connection,
    days: u32,
    home: String,
    last: HashMap<u64, Last>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The directory and file are made private before anything is written; SQLite
/// gives its journal files the database's own mode.
fn private(path: &Path) -> Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .context("the memory path has no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    #[cfg(unix)]
    {
        shut(dir, 0o700)?;
        shut(path, 0o600)?;
    }
    Ok(())
}

/// Takes everyone but the owner off `path`. One that is already so is left as
/// it is: the system refuses to change some folders that are.
#[cfg(unix)]
fn shut(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let now = std::fs::metadata(path).with_context(|| format!("read {}", path.display()))?;
    if now.permissions().mode() & 0o077 == 0 {
        return Ok(());
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .with_context(|| format!("make {} private", path.display()))
}

/// Every string in a value, redacted again.
fn scrub(value: &mut Value) {
    match value {
        Value::String(s) => *s = clean(s),
        Value::Array(items) => items.iter_mut().for_each(scrub),
        Value::Object(map) => map.values_mut().for_each(scrub),
        _ => {}
    }
}

fn state_name(state: State) -> &'static str {
    match state {
        State::Working => "working",
        State::Asking => "asking",
        State::Waiting => "waiting",
        State::Failed => "failed",
        State::Idle => "idle",
    }
}

/// A question without the command lines typed at a shell prompt.
fn untyped(question: &str, agent: bool) -> String {
    question
        .lines()
        .filter(|l| agent || typed(l).is_none_or(str::is_empty))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What is stored of a terminal: never its screen, which shows what was typed.
fn kept(terminal: &Terminal) -> Terminal {
    Terminal {
        tail: String::new(),
        question: terminal
            .question
            .as_deref()
            .map(|q| untyped(q, terminal.agent)),
        ..terminal.clone()
    }
}

/// Every string in a value without the text a step typed.
fn drop_text(value: &mut Value, texts: &[String]) {
    match value {
        Value::String(s) => {
            for text in texts {
                *s = s.replace(text, "");
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| drop_text(v, texts)),
        Value::Object(map) => map.values_mut().for_each(|v| drop_text(v, texts)),
        _ => {}
    }
}

impl Store {
    /// Open or create the memory at `path`, keeping `days` days of history.
    pub fn open(path: &Path, days: u32) -> Result<Self> {
        private(path)?;
        let db = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        db.busy_timeout(std::time::Duration::from_secs(2))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA secure_delete=ON;
             CREATE TABLE IF NOT EXISTS events(
               id INTEGER PRIMARY KEY, at INTEGER NOT NULL, terminal INTEGER, step INTEGER,
               state TEXT, prev TEXT, ask TEXT, body TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS events_at ON events(at);
             CREATE INDEX IF NOT EXISTS events_terminal ON events(terminal, id);
             CREATE TABLE IF NOT EXISTS habits(
               id INTEGER PRIMARY KEY, program TEXT NOT NULL, cwd TEXT NOT NULL, question TEXT NOT NULL,
               answer TEXT NOT NULL, times INTEGER NOT NULL, last INTEGER NOT NULL,
               UNIQUE(program, cwd, question));
             CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS goals(
               id INTEGER PRIMARY KEY, over INTEGER NOT NULL, updated INTEGER NOT NULL, body TEXT NOT NULL);",
        )?;
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_default();
        let store = Self {
            db,
            days,
            home,
            last: HashMap::new(),
        };
        store.prune(now())?;
        Ok(store)
    }

    fn prune(&self, at: u64) -> Result<()> {
        let oldest = at.saturating_sub(u64::from(self.days) * 86_400);
        self.db
            .execute("DELETE FROM events WHERE at < ?1", params![oldest as i64])?;
        self.db
            .execute("DELETE FROM habits WHERE last < ?1", params![oldest as i64])?;
        self.db.execute(
            "DELETE FROM goals WHERE over = 1 AND updated < ?1",
            params![oldest as i64],
        )?;
        Ok(())
    }

    /// Append one event. A `Terminals` event records only the terminals whose
    /// state, program or question changed.
    pub fn log(&mut self, event: &Event) -> Result<()> {
        self.log_at(event, now())
    }

    fn log_at(&mut self, event: &Event, at: u64) -> Result<()> {
        match event {
            Event::Terminals { terminals } => {
                for terminal in terminals {
                    let next = Last {
                        state: terminal.state,
                        program: terminal.program.clone(),
                        question: terminal.question.clone(),
                    };
                    let prev = self.last.get(&terminal.element);
                    if prev == Some(&next) {
                        continue;
                    }
                    let (prev_state, asked) =
                        prev.map_or((None, None), |p| (Some(p.state), p.question.clone()));
                    let one = Event::Terminals {
                        terminals: vec![kept(terminal)],
                    };
                    let ask = terminal
                        .question
                        .clone()
                        .or(asked)
                        .map(|q| untyped(&q, terminal.agent));
                    self.insert(
                        at,
                        &one,
                        Some(terminal.element),
                        None,
                        Some(terminal.state),
                        prev_state,
                        ask,
                    )?;
                    self.last.insert(terminal.element, next);
                }
            }
            Event::Proposed { step, .. } => {
                self.insert(at, event, step.terminal, Some(step.id), None, None, None)?
            }
            Event::Ran { step, .. } => {
                let terminal: Option<i64> = self
                    .db
                    .query_row(
                        "SELECT terminal FROM events WHERE step = ?1 ORDER BY id DESC LIMIT 1",
                        params![*step as i64],
                        |r| r.get(0),
                    )
                    .optional()?
                    .flatten();
                self.insert(
                    at,
                    event,
                    terminal.map(|t| t as u64),
                    Some(*step),
                    None,
                    None,
                    None,
                )?
            }
            Event::Mode { .. }
            | Event::Paused { .. }
            | Event::Reply { .. }
            | Event::Hint { .. }
            | Event::Answering { .. } => self.insert(at, event, None, None, None, None, None)?,
            // The record itself is saved by `keep`.
            Event::Goal { .. } | Event::Lines { .. } | Event::Computers { .. } | Event::Alive => {
                return Ok(())
            }
        }
        self.prune(at)
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &self,
        at: u64,
        event: &Event,
        terminal: Option<u64>,
        step: Option<u64>,
        state: Option<State>,
        prev: Option<State>,
        ask: Option<String>,
    ) -> Result<()> {
        let mut body = serde_json::to_value(event)?;
        if let Event::Proposed { step, .. } = event {
            // Typed text goes nowhere, not even inside the sentence about it.
            let texts: Vec<String> = step
                .acts
                .iter()
                .filter_map(|a| match a {
                    Act::Type { text } if !text.is_empty() => Some(text.clone()),
                    _ => None,
                })
                .collect();
            drop_text(&mut body, &texts);
        }
        scrub(&mut body);
        self.db.execute(
            "INSERT INTO events(at, terminal, step, state, prev, ask, body) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                at as i64,
                terminal.map(|t| t as i64),
                step.map(|s| s as i64),
                state.map(state_name),
                prev.map(state_name),
                ask.map(|a| clean(&a)),
                body.to_string()
            ],
        )?;
        Ok(())
    }

    fn records(&self, filter: &str, values: &[i64]) -> Result<Vec<Record>> {
        let sql = format!("SELECT id, at, body FROM events {filter}");
        let mut query = self.db.prepare(&sql)?;
        let rows = query.query_map(rusqlite::params_from_iter(values), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, at, body) = row?;
            let event =
                serde_json::from_str(&body).with_context(|| format!("memory record {id}"))?;
            out.push(Record {
                id: id as u64,
                at: at as u64,
                event,
            });
        }
        Ok(out)
    }

    /// The last `n` records, newest first.
    pub fn recent(&self, n: usize) -> Result<Vec<Record>> {
        self.records("ORDER BY id DESC LIMIT ?1", &[n as i64])
    }

    /// The last `n` records of one terminal, newest first.
    pub fn history(&self, terminal: u64, n: usize) -> Result<Vec<Record>> {
        self.records(
            "WHERE terminal = ?1 ORDER BY id DESC LIMIT ?2",
            &[terminal as i64, n as i64],
        )
    }

    /// What finished, failed, got stuck and was answered since `since`.
    pub fn summary(&self, since: u64) -> Result<Summary> {
        let mut out = Summary::default();
        let mut query = self.db.prepare(
            "SELECT at, terminal, state, prev, ask, body,
                    id = (SELECT MAX(id) FROM events o WHERE o.terminal = e.terminal AND o.state IS NOT NULL)
             FROM events e WHERE state IS NOT NULL OR (step IS NOT NULL AND at >= ?1) ORDER BY id",
        )?;
        let mut rows = query.query(params![since as i64])?;
        while let Some(row) = rows.next()? {
            let at = row.get::<_, i64>(0)? as u64;
            let state: Option<String> = row.get(2)?;
            let prev: Option<String> = row.get(3)?;
            let event: Event = serde_json::from_str(&row.get::<_, String>(5)?)?;
            let latest: Option<bool> = row.get(6)?;
            match event {
                Event::Ran { ok, .. } if at >= since => {
                    out.ran += 1;
                    out.errors += u32::from(!ok);
                }
                Event::Terminals { terminals } => {
                    let Some(t) = terminals.into_iter().next() else {
                        continue;
                    };
                    let item = |detail: String| Item {
                        at,
                        terminal: t.element,
                        program: t.program.clone(),
                        cwd: t.cwd.clone(),
                        detail,
                    };
                    let state = state.as_deref();
                    // Still waiting counts however long ago it began to.
                    if state == Some("asking") && latest == Some(true) {
                        out.stuck.push(item(t.question.clone().unwrap_or_default()));
                    }
                    if at < since {
                        continue;
                    }
                    match (prev.as_deref(), state) {
                        (Some("working"), Some("idle")) => out.finished.push(item(String::new())),
                        (Some("asking"), Some(next)) if next != "asking" => out
                            .answered
                            .push(item(row.get::<_, Option<String>>(4)?.unwrap_or_default())),
                        _ => {}
                    }
                    if state == Some("failed") && prev.as_deref() != Some("failed") {
                        out.failed.push(item(String::new()));
                    }
                }
                _ => {}
            }
        }
        Ok(out)
    }

    /// Record how the PERSON answered a question: what they approved, typed or
    /// dismissed. An answer Autopilot gave (`by_person` false) teaches nothing,
    /// or it would learn from itself.
    pub fn learn(
        &mut self,
        question: &str,
        program: &str,
        cwd: &str,
        answer: &str,
        by_person: bool,
    ) -> Result<()> {
        let answer = answer.trim();
        if !by_person || answer.is_empty() || clean(answer) != answer {
            return Ok(());
        }
        let Some(key) = key::key(&clean(question), cwd, &self.home) else {
            return Ok(());
        };
        let (program, cwd) = (clean(program), clean(cwd));
        let held: Option<String> = self
            .db
            .query_row(
                "SELECT answer FROM habits WHERE program = ?1 AND cwd = ?2 AND question = ?3",
                params![program, cwd, key],
                |r| r.get(0),
            )
            .optional()?;
        match held {
            // One answer against clears it.
            Some(held) if held != answer => {
                self.db.execute(
                    "DELETE FROM habits WHERE program = ?1 AND cwd = ?2 AND question = ?3",
                    params![program, cwd, key],
                )?;
            }
            _ => {
                self.db.execute(
                    "INSERT INTO habits(program, cwd, question, answer, times, last) VALUES(?1, ?2, ?3, ?4, 1, ?5)
                     ON CONFLICT(program, cwd, question) DO UPDATE SET times = times + 1, last = ?5",
                    params![program, cwd, key, answer, now() as i64],
                )?;
            }
        }
        Ok(())
    }

    /// What the person usually answers here: the answer, how often, and when
    /// last. `None` until it has been given `HABIT` times with none against.
    pub fn habit(
        &self,
        question: &str,
        program: &str,
        cwd: &str,
    ) -> Result<Option<(String, u32, u64)>> {
        let Some(key) = key::key(&clean(question), cwd, &self.home) else {
            return Ok(None);
        };
        let found = self
            .db
            .query_row(
                "SELECT answer, times, last FROM habits
                 WHERE program = ?1 AND cwd = ?2 AND question = ?3 AND times >= ?4",
                params![clean(program), clean(cwd), key, HABIT],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, u32>(1)?,
                        r.get::<_, i64>(2)? as u64,
                    ))
                },
            )
            .optional()?;
        Ok(found)
    }

    /// Everything learned, formed or not, newest first.
    pub fn habits(&self) -> Result<Vec<Habit>> {
        let mut query = self.db.prepare(
            "SELECT id, program, cwd, question, answer, times, last FROM habits ORDER BY last DESC, id DESC",
        )?;
        let rows = query.query_map([], |r| {
            let times: u32 = r.get(5)?;
            Ok(Habit {
                id: r.get::<_, i64>(0)? as u64,
                program: r.get(1)?,
                cwd: r.get(2)?,
                question: r.get(3)?,
                answer: r.get(4)?,
                times,
                last: r.get::<_, i64>(6)? as u64,
                formed: times >= HABIT,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn forget(&mut self, id: u64) -> Result<()> {
        self.db
            .execute("DELETE FROM habits WHERE id = ?1", params![id as i64])?;
        Ok(())
    }

    /// Saves a goal as it stands, secrets removed.
    pub fn keep(&mut self, goal: &Goal) -> Result<()> {
        let hidden = goal.kept();
        let mut body = serde_json::to_value(hidden.as_ref().unwrap_or(goal))?;
        scrub(&mut body);
        self.db
            .prepare_cached(
                "INSERT OR REPLACE INTO goals(id, over, updated, body) VALUES(?1, ?2, ?3, ?4)",
            )?
            .execute(params![
                goal.id as i64,
                goal.state.over(),
                goal.updated as i64,
                body.to_string()
            ])?;
        Ok(())
    }

    fn read_goals(&self, filter: &str, values: &[i64]) -> Result<Vec<Goal>> {
        let sql = format!("SELECT body FROM goals {filter}");
        let mut query = self.db.prepare(&sql)?;
        let rows = query.query_map(rusqlite::params_from_iter(values), |r| {
            r.get::<_, String>(0)
        })?;
        rows.map(|body| serde_json::from_str(&body?).context("a saved goal"))
            .collect()
    }

    pub fn goal(&self, id: u64) -> Result<Option<Goal>> {
        Ok(self.read_goals("WHERE id = ?1", &[id as i64])?.pop())
    }

    /// The last `n` goals, newest first.
    pub fn goals(&self, n: usize) -> Result<Vec<Goal>> {
        self.read_goals("ORDER BY id DESC LIMIT ?1", &[n as i64])
    }

    /// Goals not yet done, failed or stopped, oldest first.
    pub fn unfinished(&self) -> Result<Vec<Goal>> {
        self.read_goals("WHERE over = 0 ORDER BY id", &[])
    }

    /// The highest goal id given out.
    pub fn last_goal(&self) -> Result<u64> {
        let id: i64 = self
            .db
            .query_row("SELECT COALESCE(MAX(id), 0) FROM goals", [], |r| r.get(0))?;
        Ok(id as u64)
    }

    /// The last `n` records of one goal, newest first.
    pub fn steps(&self, goal: u64, n: usize) -> Result<Vec<Record>> {
        self.records(
            "WHERE json_extract(body, '$.goal') = ?1 ORDER BY id DESC LIMIT ?2",
            &[goal as i64, n as i64],
        )
    }

    /// What was set under `key`.
    pub fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO settings(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }

    /// Delete everything that happened and was learned, off the disk too.
    pub fn clear(&mut self) -> Result<()> {
        self.db.execute_batch(
            "DELETE FROM events; DELETE FROM habits; DELETE FROM goals; VACUUM; PRAGMA wal_checkpoint(TRUNCATE);",
        )?;
        self.last.clear();
        Ok(())
    }
}
