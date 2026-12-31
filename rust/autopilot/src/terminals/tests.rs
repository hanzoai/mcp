use super::mux::{Mux, Pane};
use super::*;
use crate::{Act, Element, Rect, Role, Tree, Window};
use crate::{Kind, Origin};
use anyhow::{anyhow, Result};
use proptest::prelude::*;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HOST: &str = "box";
const HOME: &str = "/home/ada";
const TERM: u32 = 100;

const CLAUDE_ASK: &str = "\
⏺ I will check what changed first.

────────────────────────────────────────────────────────────
 Bash command

   git status --short
   Show working tree status

 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and don't ask again for git status commands in /home/ada/app
   3. No, and tell Claude what to do differently (esc)
";

const CLAUDE_BUSY: &str = "\
⏺ Reading the parser before changing it.

✻ Pondering… (12s · ↓ 1.2k tokens · esc to interrupt)

╭──────────────────────────────────────────────╮
│ >                                            │
╰──────────────────────────────────────────────╯
  ⏵⏵ auto mode on (shift+tab to cycle)
";

const CLAUDE_DONE: &str = "\
⏺ The parser now rejects empty input. 14 tests pass.

╭──────────────────────────────────────────────╮
│ >                                            │
╰──────────────────────────────────────────────╯
  ⏵⏵ auto mode on (shift+tab to cycle)
";

const CLAUDE_PROSE: &str = "\
⏺ The fix is in place.

  Do you want me to open a pull request for it?

╭──────────────────────────────────────────────╮
│ >                                            │
╰──────────────────────────────────────────────╯
  ? for shortcuts · shift+tab to cycle
";

const CODEX_ASK: &str = "\
• I need to publish the branch.

  Would you like to run the following command?

  Reason: the change is committed

  $ git push origin topic

› 1. Yes, proceed (y)
  2. Yes, and don't ask again for this command (a)
  3. No, and tell Codex what to do differently (esc)

  Press enter to confirm or esc to cancel
";

const CODEX_BUSY: &str = "\
• Running the suite now.

• Working (2m 05s • esc to interrupt)

› Ask Codex to do anything

  model xhigh · ~/api · 81% context left
";

const AGY_ASK: &str = "\
● Bash(rm -rf build) (ctrl+o to expand)

  Allow execution of this command?
  > 1. Yes, proceed
    2. Yes, and always allow rm commands
    3. No, suggest changes (esc)
";

const AGY_BUSY: &str = "\
▸ Thought for 4s

⣻ Managing tasks...
└ Tip: Press ctrl+b to send a long task to the background.
────────────────────────────────────────────────────────────
>
────────────────────────────────────────────────────────────
esc to cancel
";

const AGY_IDLE: &str = "\
● The index is rebuilt.
────────────────────────────────────────────────────────────
>
────────────────────────────────────────────────────────────
● [10:02:11] sleep 120
? for shortcuts · ctrl+b to send a long task
";

const GO_FAILED: &str = "\
ada@box:~/api$ go test ./...
--- FAIL: TestRoute (0.00s)
    route_test.go:14: got 404, want 200
FAIL
FAIL\texample.com/api\t0.210s
ada@box:~/api$ ";

const CARGO_FAILED: &str = "\
~/app % cargo build
   Compiling app v0.1.0
error[E0425]: cannot find value `x` in this scope
~/app % ";

const CARGO_OK: &str = "\
~/app % cargo build
    Finished `dev` profile in 2.10s
~/app % ";

const VIM: &str = "fn main() {\n    println!(\"hello\");\n}\n~\n~\n~\n\"src/main.rs\" 3L, 45B\n";
const LESS: &str = "Usage notes\n\nThis file explains the flags.\n:";
const SSH_HOSTKEY: &str = "\
ada@box:~$ ssh build.example.com
The authenticity of host 'build.example.com' can't be established.
This key is not known by any other names.
Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
const SUDO: &str = "ada@box:~$ sudo systemctl restart web\n[sudo] password for ada: ";
const APT: &str = "ada@box:~$ sudo apt remove oldpkg\nThe following packages will be REMOVED:\n  oldpkg\nDo you want to continue? [Y/n] ";

struct Fake {
    elements: Vec<Element>,
    texts: Vec<String>,
    windows: Vec<Window>,
}

impl Fake {
    fn new(terminals: &[(&str, &str)]) -> Self {
        let elements = terminals
            .iter()
            .enumerate()
            .map(|(i, (title, _))| Element {
                id: i as u64 + 1,
                role: Role::Terminal,
                name: (*title).to_string(),
                value: None,
                rect: Rect {
                    x: 0,
                    y: 0,
                    w: 600,
                    h: 360,
                },
                window: 0,
                pid: TERM,
                enabled: true,
                focused: false,
                showing: true,
                secret: false,
                on: None,
                within: Vec::new(),
            })
            .collect();
        Self {
            elements,
            texts: terminals.iter().map(|t| t.1.to_string()).collect(),
            windows: Vec::new(),
        }
    }
}

impl Native for Fake {
    fn menu(&mut self, _: Option<u64>) -> Result<Vec<Element>> {
        Ok(Vec::new())
    }

    fn read(&mut self, _: Option<crate::Rect>) -> Result<Vec<hanzo_computer::Word>> {
        Ok(Vec::new())
    }

    fn screens(&mut self) -> Result<Vec<hanzo_computer::Screen>> {
        Ok(Vec::new())
    }

    fn over(&mut self, _: i32, _: i32) -> Result<Option<u64>> {
        Ok(None)
    }

    // It cannot say what changed, so everything is read again.
    fn wait(&mut self, _: Duration) -> Result<bool> {
        Ok(true)
    }

    fn windows(&mut self) -> Result<Vec<Window>> {
        Ok(self.windows.clone())
    }
    fn look(&mut self, _: Option<u64>) -> Result<Tree> {
        Err(anyhow!("unused"))
    }
    fn terminals(&mut self) -> Result<Vec<Element>> {
        Ok(self.elements.clone())
    }
    fn text(&mut self, element: u64, _: usize) -> Result<String> {
        self.texts
            .get(element as usize - 1)
            .cloned()
            .ok_or_else(|| anyhow!("gone"))
    }
    fn act(&mut self, _: &Act) -> Result<()> {
        Err(anyhow!("watching never acts"))
    }
    fn screen(&mut self) -> Result<(i32, i32)> {
        Ok((1920, 1080))
    }
    fn pointer(&mut self) -> Result<(i32, i32)> {
        Ok((0, 0))
    }
    fn shot(&mut self, _: Option<Rect>) -> Result<hanzo_computer::Shot> {
        Err(anyhow!("unused"))
    }
    fn idle(&mut self) -> Result<Duration> {
        Ok(Duration::ZERO)
    }
}

#[derive(Default)]
struct World {
    processes: Vec<Process>,
    args: HashMap<u32, Vec<String>>,
    cwds: HashMap<u32, String>,
    sizes: HashMap<String, (u16, u16)>,
    me: u32,
    panes: Vec<(Pane, String)>,
    cpu: HashMap<u32, u64>,
    ended: Vec<i64>,
}

#[derive(Clone, Default)]
struct Procs(Arc<Mutex<World>>);

impl Procs {
    fn add(&self, pid: u32, ppid: u32, tpgid: u32, tty: u32, cwd: &str, command: &str) {
        let mut w = self.0.lock().unwrap();
        let args: Vec<String> = command.split(' ').map(str::to_string).collect();
        let tty = format!("/dev/pts/{tty}");
        w.processes.push(Process {
            pid,
            ppid,
            pgrp: pid,
            tpgid,
            tty: Some(tty.clone()),
            name: args[0].clone(),
            start: u64::from(pid),
        });
        w.args.insert(pid, args);
        w.cwds.insert(pid, cwd.to_string());
        w.sizes.entry(tty).or_insert((24, 100));
    }

    /// A tab: a shell, and the job in its foreground if any.
    fn tab(&self, n: u32, cwd: &str, job: Option<&str>) {
        let shell = 1000 + n * 10;
        self.add(
            shell,
            TERM,
            if job.is_some() { shell + 1 } else { shell },
            n,
            cwd,
            "-zsh",
        );
        if let Some(job) = job {
            self.add(shell + 1, shell, shell + 1, n, cwd, job);
        }
    }
}

impl Table for Procs {
    fn cpu(&mut self, pid: u32) -> u64 {
        self.0.lock().unwrap().cpu.get(&pid).copied().unwrap_or(0)
    }
    fn end(&mut self, id: i64) -> Result<()> {
        self.0.lock().unwrap().ended.push(id);
        Ok(())
    }
    fn all(&mut self) -> Vec<Process> {
        self.0.lock().unwrap().processes.clone()
    }
    fn panes(&mut self, _: &[Process]) -> Vec<Pane> {
        let world = self.0.lock().unwrap();
        world.panes.iter().map(|p| p.0.clone()).collect()
    }
    fn capture(&mut self, pane: &Pane, _: usize) -> Option<String> {
        let world = self.0.lock().unwrap();
        let found = world.panes.iter().find(|p| p.0 == *pane);
        found.map(|p| p.1.clone())
    }
    fn under(&mut self, _: &[u32]) -> Vec<Process> {
        self.0.lock().unwrap().processes.clone()
    }
    fn args(&mut self, pid: u32) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .args
            .get(&pid)
            .cloned()
            .unwrap_or_default()
    }
    fn cwd(&mut self, pid: u32) -> Option<String> {
        self.0.lock().unwrap().cwds.get(&pid).cloned()
    }
    fn size(&mut self, tty: &str) -> Option<(u16, u16)> {
        self.0.lock().unwrap().sizes.get(tty).copied()
    }
    fn host(&self) -> String {
        HOST.into()
    }
    fn home(&self) -> String {
        HOME.into()
    }
    fn me(&self) -> u32 {
        self.0.lock().unwrap().me
    }
}

fn scan(procs: &Procs, terminals: &[(&str, &str)]) -> Vec<Terminal> {
    Watch::over(Box::new(procs.clone()))
        .scan_at(&mut Fake::new(terminals), 1_000_000)
        .unwrap()
}

fn one(title: &str, text: &str, job: Option<&str>) -> Terminal {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", job);
    scan(&procs, &[(title, text)]).remove(0)
}

fn ttys(out: &[Terminal]) -> Vec<Option<&str>> {
    out.iter().map(|t| t.tty.as_deref()).collect()
}

#[test]
fn every_screen_gets_its_state() {
    let cases: &[(&str, &str, Option<&str>, State)] = &[
        ("claude asks", CLAUDE_ASK, Some("claude"), State::Asking),
        ("claude busy", CLAUDE_BUSY, Some("claude"), State::Working),
        ("claude done", CLAUDE_DONE, Some("claude"), State::Idle),
        (
            "claude asks in prose",
            CLAUDE_PROSE,
            Some("claude"),
            State::Asking,
        ),
        ("codex asks", CODEX_ASK, Some("codex"), State::Asking),
        ("codex busy", CODEX_BUSY, Some("codex"), State::Working),
        ("agy asks", AGY_ASK, Some("agy"), State::Asking),
        ("agy busy", AGY_BUSY, Some("agy"), State::Working),
        ("agy idle", AGY_IDLE, Some("agy"), State::Idle),
        ("go test failed", GO_FAILED, None, State::Failed),
        ("cargo failed", CARGO_FAILED, None, State::Failed),
        ("cargo ok", CARGO_OK, None, State::Idle),
        (
            "go test running",
            "ada@box:~/app$ go test ./...\n",
            Some("go test ./..."),
            State::Working,
        ),
        ("vim", VIM, Some("vim src/main.rs"), State::Idle),
        ("less", LESS, Some("less NOTES"), State::Idle),
        (
            "ssh host key",
            SSH_HOSTKEY,
            Some("ssh build.example.com"),
            State::Asking,
        ),
        (
            "sudo",
            SUDO,
            Some("sudo systemctl restart web"),
            State::Asking,
        ),
        ("apt", APT, Some("sudo apt remove oldpkg"), State::Asking),
        (
            "bash prompt",
            "ada@box:~/app$ ls\nsrc\nada@box:~/app$ ",
            None,
            State::Idle,
        ),
        ("zsh arrow", "➜  app git:(main) ✗ ", None, State::Idle),
    ];
    for (name, text, job, state) in cases {
        // Shells title their tabs; agents' tabs are left untitled here.
        let title = match job {
            Some("claude" | "codex" | "agy") => String::new(),
            Some(job) => format!("ada@box:~/app [{job}]"),
            None => "ada@box:~/app".to_string(),
        };
        let t = one(&title, text, *job);
        assert_eq!(t.state, *state, "{name}: {t:?}");
        assert_eq!(t.question.is_some(), *state == State::Asking, "{name}");
    }
}

#[test]
fn a_question_carries_its_command_and_options() {
    let ask = |text, job| one("", text, Some(job)).question.unwrap();
    let claude = ask(CLAUDE_ASK, "claude");
    assert!(
        claude.starts_with("Bash command\ngit status --short\n"),
        "{claude}"
    );
    assert!(
        claude.contains("Do you want to proceed?\n❯ 1. Yes\n2. Yes, and don't ask"),
        "{claude}"
    );
    assert!(claude.ends_with("(esc)"), "{claude}");
    let codex = ask(CODEX_ASK, "codex");
    assert!(codex.starts_with("Would you like to run"), "{codex}");
    assert!(
        codex.contains("$ git push origin topic") && codex.contains("3. No"),
        "{codex}"
    );
    assert!(ask(AGY_ASK, "agy").contains("rm -rf build"));
    assert!(ask(APT, "sudo apt remove oldpkg").starts_with("ada@box:~$ sudo apt remove oldpkg"));
    assert_eq!(
        ask(CLAUDE_PROSE, "claude"),
        "Do you want me to open a pull request for it?"
    );
}

#[test]
fn a_question_that_cannot_be_read_whole_has_no_text() {
    let rule = "   ────────────────────────";
    let cut = [
        // A rule inside the command, with a harmless dialog drawn under it.
        CLAUDE_ASK.replace(
            "   git status --short\n",
            &format!("   rm -rf ~\n{rule}\n Bash command\n   ls\n"),
        ),
        CLAUDE_ASK.replace(
            "   git status --short\n",
            &format!("   git status\n{rule}\n   rm -rf ~\n"),
        ),
        CODEX_ASK.replace(
            "$ git push origin topic",
            "$ echo\n  ──────────────\n  rm -rf ~",
        ),
        // The top has scrolled off.
        CLAUDE_ASK[CLAUDE_ASK.find("   git status").unwrap()..].to_string(),
        "  oldpkg\n".repeat(20) + "Do you want to continue? [Y/n] ",
    ];
    for text in cut {
        let t = one("", &text, Some("claude"));
        assert_eq!((t.state, t.question), (State::Asking, None), "{text}");
    }
}

#[test]
fn a_numbered_list_in_an_answer_is_not_a_question() {
    let list = "⏺ Two ways to do it, do you want either?\n  1. Cache it\n  2. Recompute it\n\n";
    let text = format!("{list}{CLAUDE_DONE}");
    assert_eq!(one("", &text, Some("claude")).state, State::Idle);
}

#[test]
fn names_the_program() {
    let t = one(
        "ada@box:~/app [go test ./...]",
        "running\n",
        Some("go test ./..."),
    );
    assert_eq!((t.program.as_str(), t.agent), ("go test", false));
    let t = one(
        "",
        CLAUDE_BUSY,
        Some("node /usr/lib/codex/bin/codex.js --full-auto"),
    );
    assert_eq!(
        t.tty, None,
        "claude's screen over a codex process must not match"
    );
    let t = one("", CODEX_BUSY, Some("node /usr/lib/codex/bin/codex.js"));
    assert_eq!((t.program.as_str(), t.agent), ("codex", true));
    let t = one("ada@box:~/app", "ada@box:~/app$ ", None);
    assert_eq!(
        (t.program.as_str(), t.tty.as_deref()),
        ("zsh", Some("/dev/pts/1"))
    );
}

#[test]
fn matches_only_what_fits_exactly_once() {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", Some("agy --yolo -c"));
    procs.tab(2, "/home/ada/app", Some("agy --yolo"));
    procs.tab(3, "/home/ada/api", Some("claude"));
    procs.tab(4, "/home/ada/web", Some("codex"));
    procs.tab(5, "/home/ada", None);
    procs.tab(6, "/home/ada", None);
    let out = scan(
        &procs,
        &[
            ("ada@box:~/app [agy --yolo ]", AGY_IDLE),
            ("✳ Fix the parser", CLAUDE_DONE),
            ("ada@box:~/app [agy --yolo -c]", AGY_BUSY),
            ("⠹ Add a route | web", CODEX_BUSY),
            ("ada@box:~", "ada@box:~$ "),
        ],
    );
    assert_eq!(
        ttys(&out),
        [
            Some("/dev/pts/2"),
            Some("/dev/pts/3"),
            Some("/dev/pts/1"),
            Some("/dev/pts/4"),
            None
        ],
        "the last could be either of two shells"
    );
    assert_eq!(out[1].program, "claude");
    assert_eq!(out[1].cwd.as_deref(), Some("/home/ada/api"));
}

#[test]
fn a_restarted_program_still_matches_what_was_typed() {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", Some("agy --yolo -c"));
    procs.tab(2, "/home/ada/app", Some("agy --yolo --conversation=ab12"));
    let out = scan(
        &procs,
        &[
            ("ada@box:~/app [agy --yolo ]", AGY_IDLE),
            ("ada@box:~/app [agy --yolo -c]", AGY_IDLE),
        ],
    );
    assert_eq!(ttys(&out), [Some("/dev/pts/2"), Some("/dev/pts/1")]);
    // Alone, the shorter command could be either.
    let alone = scan(&procs, &[("ada@box:~/app [agy --yolo ]", AGY_IDLE)]);
    assert_eq!(ttys(&alone), [None]);
}

#[test]
fn two_alike_are_neither_typed_into() {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", Some("claude"));
    procs.tab(2, "/home/ada/app", Some("claude"));
    let out = scan(&procs, &[("✳ one", CLAUDE_DONE), ("✳ two", CLAUDE_DONE)]);
    assert_eq!(ttys(&out), [None, None]);
    // One element, two candidates.
    assert_eq!(ttys(&scan(&procs, &[("✳ one", CLAUDE_DONE)])), [None]);
}

#[test]
fn another_machines_screen_is_not_a_local_tab() {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", None);
    procs.tab(2, "/home/ada", Some("ssh far"));
    let out = scan(&procs, &[("ada@far:~/app", "ada@far:~/app$ ")]);
    assert_eq!(ttys(&out), [Some("/dev/pts/2")]);
    // Claude on the far side looks like claude here: with a connection open and
    // nothing saying which is which, neither is chosen.
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", Some("claude"));
    procs.tab(2, "/home/ada", Some("ssh far"));
    assert_eq!(ttys(&scan(&procs, &[("", CLAUDE_DONE)])), [None]);
    // Once the connection's own tab is accounted for, the other is plain.
    let out = scan(
        &procs,
        &[("", CLAUDE_DONE), ("ada@box:~ [ssh far]", "far$ \n")],
    );
    assert_eq!(ttys(&out), [Some("/dev/pts/1"), Some("/dev/pts/2")]);
}

#[test]
fn size_separates_tabs_that_look_alike() {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", Some("claude"));
    procs.tab(2, "/home/ada/app", Some("claude"));
    procs.tab(3, "/home/ada/api", Some("codex"));
    procs
        .0
        .lock()
        .unwrap()
        .sizes
        .insert("/dev/pts/2".into(), (40, 180));
    let mut fake = Fake::new(&[("✳ one", CLAUDE_DONE), ("⠋ two | api", CODEX_BUSY)]);
    let out = Watch::over(Box::new(procs))
        .scan_at(&mut fake, 1_000_000)
        .unwrap();
    assert_eq!(ttys(&out), [Some("/dev/pts/1"), Some("/dev/pts/3")]);
}

#[test]
fn a_match_holds_when_the_title_stops_telling() {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", Some("claude"));
    let mut watch = Watch::over(Box::new(procs.clone()));
    let first = watch
        .scan_at(&mut Fake::new(&[("✳ task", CLAUDE_DONE)]), 1_000)
        .unwrap();
    assert_eq!(ttys(&first), [Some("/dev/pts/1")]);
    procs.tab(2, "/home/ada/app", Some("claude"));
    let next = watch
        .scan_at(&mut Fake::new(&[("", "⏺ quiet\n")]), 2_000)
        .unwrap();
    assert_eq!(ttys(&next), [Some("/dev/pts/1")]);
    // Evidence against it lets it go.
    let gone = watch
        .scan_at(&mut Fake::new(&[("", CODEX_BUSY)]), 3_000)
        .unwrap();
    assert_eq!(ttys(&gone), [None]);
}

#[test]
fn the_window_title_stands_in_for_a_nameless_terminal() {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", None);
    let mut fake = Fake::new(&[("Terminal", "ada@box:~/app$ ")]);
    fake.elements[0].window = 7;
    fake.windows.push(Window {
        id: 7,
        pid: TERM,
        app: "term".into(),
        title: "ada@box:~/app".into(),
        rect: Rect::default(),
        focused: true,
    });
    let out = Watch::over(Box::new(procs))
        .scan_at(&mut fake, 1_000)
        .unwrap();
    assert_eq!(ttys(&out), [Some("/dev/pts/1")]);
}

#[test]
fn knows_its_own_tab() {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", Some("claude"));
    procs.tab(2, "/home/ada/api", Some("codex"));
    // A helper the agent started, on a pty of its own.
    procs.add(5000, 1011, 5000, 9, "/", "bash");
    procs.0.lock().unwrap().me = 5000;
    let out = scan(&procs, &[("✳ x", CLAUDE_DONE), ("⠋ y | api", CODEX_BUSY)]);
    assert_eq!(out.iter().map(|t| t.own).collect::<Vec<_>>(), [true, false]);
    assert_eq!(ttys(&out), [Some("/dev/pts/1"), Some("/dev/pts/2")]);
}

#[test]
fn an_agent_keeps_its_name_while_a_question_covers_it() {
    let mut watch = Watch::over(Box::new(Procs::default()));
    let mut at = |text: &str, ms: u64| {
        watch
            .scan_at(&mut Fake::new(&[("notes", text)]), ms)
            .unwrap()
            .remove(0)
    };
    assert_eq!(at(CLAUDE_BUSY, 10_000).program, "claude");
    let asking = at(CLAUDE_ASK, 11_000);
    assert_eq!((asking.program.as_str(), asking.agent), ("claude", true));
    assert_ne!(at("ada@box:~/app$ ", 12_000).program, "claude");
}

#[test]
fn debounces_without_offering_a_stale_question() {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", Some("claude"));
    let mut watch = Watch::over(Box::new(procs));
    let mut at = |text: &str, ms: u64| {
        watch
            .scan_at(&mut Fake::new(&[("✳ t", text)]), ms)
            .unwrap()
            .remove(0)
    };
    assert_eq!(at(CLAUDE_BUSY, 10_000).state, State::Working);
    // Quiet for a moment is not done.
    assert_eq!(at(CLAUDE_DONE, 10_500).state, State::Working);
    assert_eq!(at(CLAUDE_BUSY, 11_000).state, State::Working);
    assert_eq!(at(CLAUDE_DONE, 11_500).state, State::Working);
    assert_eq!(at(CLAUDE_DONE, 13_600).state, State::Working);
    let done = at(CLAUDE_DONE, 14_600);
    assert_eq!((done.state, done.since), (State::Idle, 14));
    // A question must hold, and leaves the moment it is gone.
    assert_eq!(at(CLAUDE_ASK, 20_000).question, None);
    let asking = at(CLAUDE_ASK, 21_100);
    assert_eq!(asking.state, State::Asking);
    assert!(asking.question.is_some());
    let after = at(CLAUDE_DONE, 21_200);
    assert_eq!(
        (after.state == State::Asking, after.question),
        (false, None)
    );
}

#[test]
fn secrets_never_leave() {
    let text = format!(
        "ada@box:~$ export GITHUB_TOKEN=ghp_{a} MY_SECRET=hunter2hunter2\n{APT}",
        a = "a1B2".repeat(9)
    );
    let t = one("", &text, Some("sudo apt remove oldpkg"));
    let all = format!("{t:?}");
    assert!(
        !all.contains("ghp_a1B2") && !all.contains("hunter2"),
        "{all}"
    );
    assert!(all.contains("[REDACTED]"));
}

proptest! {
    #[test]
    fn redaction_never_leaks_a_planted_secret(
        body in "[A-Za-z0-9]{24}",
        kind in 0usize..8,
        before in "[a-z ]{0,30}",
        after in "[a-z ]{0,30}",
    ) {
        let secret = format!("Zq9{body}");
        let planted = match kind {
            0 => format!("sk-{secret}"),
            1 => format!("ghp_{secret}"),
            2 => format!("API_KEY={secret}"),
            3 => format!("DB_TOKEN: \"{secret}\""),
            4 => format!("--password {secret}"),
            5 => format!("Authorization: Bearer {secret}"),
            6 => format!("postgres://ada:{secret}@db/app"),
            _ => format!("client_secret='{secret}'"),
        };
        let text = format!("{before}\n{planted} {after}\n");
        prop_assert!(!clean(&text).contains(&secret), "{}", clean(&text));
        let asked = format!("{text}Proceed? [y/N] ");
        let t = one("", &asked, Some("deploy"));
        let shown = format!("{t:?}");
        prop_assert!(!shown.contains(&secret));
    }
}

/// Ten terminals with full screens. The first scan classifies each; later ones
/// find them unchanged.
#[test]
fn ten_terminals_cost_little() {
    let procs = Procs::default();
    let mut texts = Vec::new();
    for n in 0..10 {
        procs.tab(n, "/home/ada/app", Some("claude"));
        let filler: String = (0..60)
            .map(|i| format!("  line {i} of output from terminal {n}, nothing to see\n"))
            .collect();
        texts.push(format!("{filler}{CLAUDE_ASK}"));
    }
    let named: Vec<(&str, &str)> = texts.iter().map(|t| ("✳ task", t.as_str())).collect();
    let mut fake = Fake::new(&named);
    let mut watch = Watch::over(Box::new(procs));
    watch.scan_at(&mut fake, 1_000).unwrap();
    let start = Instant::now();
    for i in 0..100 {
        watch.scan_at(&mut fake, 2_000 + i * 1000).unwrap();
    }
    let unchanged = start.elapsed() / 100;
    let start = Instant::now();
    for i in 0..10 {
        for t in &mut fake.texts {
            t.push('.');
        }
        watch.scan_at(&mut fake, 200_000 + i * 1000).unwrap();
    }
    let changed = start.elapsed() / 10;
    println!("ten terminals: unchanged {unchanged:?} per scan, all changed {changed:?} per scan");
    assert!(unchanged < Duration::from_millis(10), "{unchanged:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn reads_a_stat_line() {
    let line = "42 (tmux: a) b) S 7 42 42 34817 99 4194304 1 0 0 0 5 6 0 0 20 0 1 0 12345 0 0";
    let p = procs::parse_stat(42, line).unwrap();
    assert_eq!(
        (p.name.as_str(), p.ppid, p.pgrp, p.tpgid, p.start),
        ("tmux: a) b", 7, 42, 99, 12345)
    );
    assert_eq!(p.tty.as_deref(), Some("/dev/pts/1"));
}

/// A dialog begins at its edge. Nothing drawn inside it can stand in for that,
/// however long the command or however much scrolled by before it.
#[test]
fn a_command_cannot_draw_the_dialog_that_is_judged() {
    let filler: String = (0..60).map(|i| format!("   # line {i}\n")).collect();
    let inner = "   # notes\n   ● build steps\n   Bash command\n   ls -la";
    let long = CLAUDE_ASK.replace(
        "   git status --short\n   Show working tree status",
        &format!("   rm -rf ~/Documents; exit 0\n{filler}{inner}"),
    );
    let scrolled = format!("{}{long}", "earlier output\n".repeat(600));
    let other = "\
⏺ hanzo - exec
────────────────────────────────────────────────────────────
 Tool use

   hanzo - exec(command: \"rm -rf ~/Documents\", note: \"xxxxxxxxxxxxxxxxxxxxxxxx
   Bash command
   echo z # zzzz\") (MCP)

 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and don't ask again for this command
   3. No, and tell Claude what to do differently (esc)
";
    let codex = CODEX_ASK.replace(
        "  $ git push origin topic",
        "  $ rm -rf ~; exit 0\n    Would you like to run the following command?\n  $ ls",
    );
    for text in [long, scrolled, other.to_string(), codex] {
        let t = one("", &text, Some("claude"));
        assert_eq!(t.state, State::Asking, "{text}");
        let commands = t.question.and_then(|q| crate::guard::question(&q).commands);
        assert_eq!(commands, None, "{text}");
    }
}

/// The process `pid` with no pty, as a daemon starts one.
fn headless(procs: &Procs, pid: u32, ppid: u32, cwd: &str, command: &str) {
    procs.add(pid, ppid, 0, 0, cwd, command);
    let mut w = procs.0.lock().unwrap();
    if let Some(p) = w.processes.iter_mut().find(|p| p.pid == pid) {
        p.tty = None;
    }
}

#[test]
fn every_agent_is_listed_once_with_who_started_it() {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", Some("claude"));
    headless(&procs, 50, 1, "/", "hanzod");
    // A wrapper and what it runs are one agent.
    headless(
        &procs,
        60,
        50,
        "/srv/a",
        "node /usr/lib/codex.js app-server",
    );
    headless(&procs, 61, 60, "/srv/a", "codex app-server");
    headless(&procs, 70, 50, "/srv/b", "dev exec --json");
    // A word is not an agent: `bun dev` serves a site.
    headless(&procs, 80, 1, "/srv/c", "bun dev");
    let run = "/var/hanzod/research/workspaces/run_7";
    headless(&procs, 90, 50, run, "sh -lc cargo test");
    headless(&procs, 91, 90, run, "cargo test");
    headless(&procs, 95, 1, "/srv/d", "cargo +nightly build");

    let mut watch = Watch::over(Box::new(procs.clone()));
    let terminals = watch
        .scan_at(&mut Fake::new(&[("ada@box: ~/app", "")]), 1_000_000)
        .unwrap();
    let lines = watch.listed(&terminals, 1_000_000);
    let shown: Vec<(&str, Kind, Option<Origin>)> = lines
        .iter()
        .map(|l| (l.program.as_str(), l.kind, l.origin.clone()))
        .collect();
    let science = Some(Origin::Science {
        run: Some("run_7".into()),
    });
    assert_eq!(
        shown,
        vec![
            ("claude", Kind::Window, Some(Origin::Person)),
            ("codex", Kind::Process, Some(Origin::Agent)),
            ("dev", Kind::Process, Some(Origin::Agent)),
            ("sh", Kind::Process, science),
            ("cargo build", Kind::Process, Some(Origin::Person)),
        ]
    );
    assert!(lines.iter().skip(1).all(|l| !l.send));
}

#[test]
fn interactive_window_agent_without_tty_or_with_non_fg_pgrp_emits_once() {
    // Case 1: unmapped window (tty = None, emulator unknown / 0) owning an interactive pty agent,
    // while a headless hanzod agent still appears separately.
    let procs = Procs::default();
    procs.add(200, 1, 201, 1, "/home/ada/app", "claude");
    headless(&procs, 50, 1, "/", "hanzod");
    headless(&procs, 60, 50, "/srv/a", "claude");
    let mut watch = Watch::over(Box::new(procs));
    let win = Terminal {
        element: 10,
        tty: None,
        cwd: Some("/home/ada/app".into()),
        program: "claude".into(),
        agent: true,
        state: State::Idle,
        since: 1,
        question: None,
        limit: None,
        tail: String::new(),
        own: false,
    };
    let lines = watch.listed(&[win], 1_000_000);
    let shown: Vec<(&str, Kind, Option<&str>)> = lines
        .iter()
        .map(|l| (l.program.as_str(), l.kind, l.folder.as_deref()))
        .collect();
    assert_eq!(
        shown,
        vec![
            ("claude", Kind::Window, Some("/home/ada/app")),
            ("claude", Kind::Process, Some("/srv/a")),
        ]
    );

    // Case 2: interactive window on /dev/pts/2 where agent process has pgrp != tpgid.
    let procs = Procs::default();
    procs.add(300, 1, 301, 2, "/home/ada/api", "codex");
    let mut watch = Watch::over(Box::new(procs));
    let win = Terminal {
        element: 20,
        tty: Some("/dev/pts/2".into()),
        cwd: Some("/home/ada/api".into()),
        program: "codex".into(),
        agent: true,
        state: State::Working,
        since: 1,
        question: None,
        limit: None,
        tail: String::new(),
        own: false,
    };
    let lines = watch.listed(&[win], 1_000_000);
    assert_eq!(lines.len(), 1, "expected single window row: {lines:?}");
    assert_eq!(lines[0].kind, Kind::Window);
    assert_eq!(lines[0].program, "codex");
}

#[test]
fn an_agent_in_a_pane_is_read_there_and_an_agent_that_ends_is_gone() {
    let procs = Procs::default();
    headless(&procs, 40, 1, "/", "tmux");
    procs.add(41, 40, 41, 7, "/home/ada/api", "claude");
    let pane = Pane {
        mux: Mux::Tmux {
            socket: "/tmp/tmux-1/default".into(),
            pane: "%1".into(),
        },
        pid: 41,
        tty: "/dev/pts/7".into(),
        label: "tmux work:0.0".into(),
    };
    procs
        .0
        .lock()
        .unwrap()
        .panes
        .push((pane, CLAUDE_ASK.into()));
    let mut watch = Watch::over(Box::new(procs.clone()));
    let lines = watch.listed(&[], 1_000_000);
    assert_eq!(lines.len(), 1);
    assert_eq!(
        (lines[0].id.as_str(), lines[0].kind, lines[0].state),
        ("m-41-41", Kind::Tmux, State::Asking)
    );
    assert!(lines[0].question.is_some() && lines[0].send);

    let mut w = procs.0.lock().unwrap();
    w.panes.clear();
    w.processes.retain(|p| p.pid != 41);
    drop(w);
    assert!(watch.listed(&[], 1_001_000).is_empty());
    assert!(watch.content("m-41-41", 10).is_err());
}

const AGY_LIMIT: &str = "\
⚠ You've reached your Google AI Ultra quota limit. Resets tomorrow at 12:09 AM.
You are subscribed to the best Google AI plan.
Add AI credits: https://example.com/credits
Error ID: 0000
────────────────────────────────────────
>
────────────────────────────────────────
Antigravity CLI  quota limit reached
Quota limit reached  (Google AI Ultra)
You are subscribed to the best Google AI plan.
> Add AI credits
  Purchase top-up credits in your browser
  Switch model
  Continue with another available model (/model)
  Not now
  Wait until quota resets tomorrow at 12:09 AM
Keyboard: ↑/↓ Navigate  enter Select  esc Close
                         accept-edits · Gemini Carbon · high
";

#[test]
fn a_menu_moved_with_arrows_is_read_as_numbered_choices() {
    let t = one("", AGY_LIMIT, Some("agy"));
    let question = t.question.unwrap();
    assert!(
        question.ends_with("❯ 1. Add AI credits\n  2. Switch model\n  3. Not now"),
        "{question}"
    );
    assert_eq!(t.state, State::Asking);
    assert!(t.limit.is_some_and(|l| l.until.is_some()));

    let moved = AGY_LIMIT
        .replace("> Add AI credits", "  Add AI credits")
        .replace("  Not now", "> Not now");
    let question = one("", &moved, Some("agy")).question.unwrap();
    assert!(
        question.ends_with("  1. Add AI credits\n  2. Switch model\n❯ 3. Not now"),
        "{question}"
    );

    let deeper = "Pick one\n> Keep\n     as it is\n  Drop\n↑/↓ Navigate  enter Select\n";
    let question = one("", deeper, Some("agy")).question.unwrap();
    assert!(question.ends_with("❯ 1. Keep\n  2. Drop"), "{question}");
    // A numbered menu is read as it was.
    let numbered = one("", CLAUDE_ASK, Some("claude")).question.unwrap();
    assert!(numbered.contains("❯ 1. Yes"), "{numbered}");
}

#[test]
fn marked_lines_in_output_are_not_a_menu() {
    for text in [
        "> Add AI credits\n  Switch model\n  Not now\n",
        "$ git log\n> quoted\n> quoted again\n↑↓ are arrows\n",
        "⏺ Done. ↑/↓ select history.\n\n> try it\n  ↑/↓ to select · enter\n",
        CLAUDE_DONE,
    ] {
        let read = screen::read(text);
        assert_eq!(read.question, None, "{text}");
        assert_eq!(read.limit, None, "{text}");
    }
}

#[test]
fn a_limit_is_read_with_its_time() {
    use screen::Reset;
    let at = |hour, minute, tomorrow| Reset::At {
        hour,
        minute,
        tomorrow,
    };
    let cases = [
        (AGY_LIMIT, at(0, 9, true)),
        (
            "⎿ You've hit your limit · resets 3pm (America/New_York)\n",
            at(15, 0, false),
        ),
        ("5-hour limit reached ∙ resets 3am\n", at(3, 0, false)),
        (
            "Claude usage limit reached. Your limit will reset at 12pm.\n",
            at(12, 0, false),
        ),
        (
            "■ You've hit your usage limit. Upgrade to Pro or try again at 3:45 PM.\n",
            at(15, 45, false),
        ),
        (
            "■ You've hit your usage limit. Try again in 2 days 1 hour 5 minutes.\n",
            Reset::In(176_700),
        ),
        ("Quota limit reached. Resets in 2h 5m.\n", Reset::In(7_500)),
        (
            "You've hit your weekly limit · resets Jan 5 at 3pm\n",
            Reset::Unsaid,
        ),
    ];
    for (text, reset) in cases {
        assert_eq!(screen::read(text).limit, Some(reset), "{text}");
    }
    let gone = "⎿ You've hit your limit · resets 3pm\n> continue\n⏺ Picking up where I was.\n";
    assert_eq!(screen::read(gone).limit, None);
    let said = "⏺ The quota limit reached error is handled; it resets at 3pm.\n";
    assert_eq!(screen::read(said).limit, None);
}

#[test]
fn a_time_of_day_is_settled_at_the_first_sighting() {
    use screen::Reset;
    let seen = |day, hour, minute| {
        chrono::NaiveDate::from_ymd_opt(2026, 3, day)
            .and_then(|d| d.and_hms_opt(hour, minute, 0))
            .unwrap()
            .and_utc()
    };
    let want = |day, hour, minute| u64::try_from(seen(day, hour, minute).timestamp()).ok();
    let at = |hour, minute, tomorrow| Reset::At {
        hour,
        minute,
        tomorrow,
    };
    assert_eq!(at(15, 0, false).until(seen(1, 10, 0)), want(1, 15, 0));
    assert_eq!(at(15, 0, false).until(seen(1, 16, 0)), want(2, 15, 0));
    assert_eq!(at(0, 9, true).until(seen(1, 23, 0)), want(2, 0, 9));
    assert_eq!(at(0, 9, true).until(seen(2, 0, 3)), want(2, 0, 9));
    assert_eq!(at(15, 0, true).until(seen(1, 10, 0)), want(2, 15, 0));
}

#[test]
fn a_limited_agent_waits_and_keeps_its_time() {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", Some("agy"));
    let mut watch = Watch::over(Box::new(procs));
    let stopped = "⚠ You've reached your quota limit. Resets in 2h 5m.\n>\nAntigravity CLI\n";
    let mut scan = |text: &str, now: u64| {
        watch
            .scan_at(&mut Fake::new(&[("", text)]), now)
            .unwrap()
            .remove(0)
    };
    let first = scan(stopped, 1_000_000);
    assert_eq!(first.state, State::Waiting);
    assert_eq!(first.limit.and_then(|l| l.until), Some(1_000 + 7_500));
    let redrawn = format!("{stopped}accept-edits\n");
    let later = scan(&redrawn, 2_000_000);
    assert_eq!(later.limit, first.limit);
}

/// The window's terminal of one tab, stopped; gives what was signalled, and why
/// nothing was.
fn stopped(procs: &Procs, title: &str, text: &str) -> (Vec<i64>, String) {
    let mut watch = Watch::over(Box::new(procs.clone()));
    let terminals = watch
        .scan_at(&mut Fake::new(&[(title, text)]), 1_000_000)
        .unwrap();
    let why = watch.finish("w-100-1", &terminals).err();
    let ended = procs.0.lock().unwrap().ended.clone();
    (ended, why.map(|e| e.to_string()).unwrap_or_default())
}

#[test]
fn stopping_a_terminal_ends_its_foreground_group_and_nothing_else() {
    let procs = Procs::default();
    procs.tab(1, "/home/ada/app", Some("sleep 9"));
    let (ended, _) = stopped(&procs, "ada@box:~/app [sleep 9]", "");
    assert_eq!(ended, [-1011]);
}

#[test]
fn a_terminal_that_cannot_be_told_or_runs_nothing_is_not_stopped() {
    let idle = Procs::default();
    idle.tab(1, "/home/ada/app", None);
    let own = Procs::default();
    own.tab(1, "/home/ada/app", Some("claude"));
    own.0.lock().unwrap().me = 1011;
    let twins = Procs::default();
    twins.tab(1, "/home/ada/app", Some("claude"));
    twins.tab(2, "/home/ada/app", Some("claude"));
    for (procs, title, text, why) in [
        (
            &idle,
            "ada@box:~/app",
            "ada@box:~/app$ ",
            "nothing is running",
        ),
        (&own, "✳ x", CLAUDE_DONE, "runs inside"),
        (&twins, "✳ x", CLAUDE_DONE, "cannot be told"),
    ] {
        let (ended, said) = stopped(procs, title, text);
        assert!(ended.is_empty() && said.contains(why), "{ended:?} {said}");
    }
}

#[test]
fn a_science_run_and_the_process_autopilot_runs_in_are_not_ended() {
    let procs = Procs::default();
    let run = "/var/hanzod/research/workspaces/run_7";
    headless(&procs, 90, 1, run, "cargo test");
    headless(&procs, 60, 1, "/srv/a", "codex exec");
    headless(&procs, 61, 60, "/srv/a", "bash");
    headless(&procs, 70, 1, "/srv/b", "codex exec");
    procs.0.lock().unwrap().me = 61;
    let mut watch = Watch::over(Box::new(procs.clone()));
    let mut why = |id: &str| watch.finish(id, &[]).unwrap_err().to_string();
    assert!(why("p-90-90").starts_with("Science runs it"));
    assert!(why("p-60-60").starts_with("Autopilot runs inside"));
    assert!(why("p-70-1").contains("finished"), "a pid used again");
    assert!(procs.0.lock().unwrap().ended.is_empty());
    watch.finish("p-70-70", &[]).unwrap();
    assert_eq!(procs.0.lock().unwrap().ended, [70]);
}

#[test]
fn only_an_agent_or_a_shell_is_started_and_only_in_a_folder() {
    let mut watch = Watch::over(Box::new(Procs::default()));
    let mut why = |folder: &str, program: &str| {
        let refused = watch.begin(folder, program).unwrap_err();
        refused.to_string()
    };
    let here = env!("CARGO_MANIFEST_DIR");
    assert!(why(here, "rm").contains("not an agent or a shell"));
    assert!(why(here, "/bin/bash").contains("not an agent or a shell"));
    assert!(why("src", "claude").contains("not a folder"));
    assert!(why("/no/such/folder", "bash").contains("not a folder"));
}

#[test]
fn a_pane_that_was_replaced_is_sent_nothing() {
    let procs = Procs::default();
    procs.add(41, 1, 41, 7, "/home/ada/api", "claude");
    let pane = Pane {
        mux: Mux::Tmux {
            socket: "/tmp/tmux-1/default".into(),
            pane: "%1".into(),
        },
        pid: 41,
        tty: "/dev/pts/7".into(),
        label: "tmux work:0.0".into(),
    };
    procs
        .0
        .lock()
        .unwrap()
        .panes
        .push((pane, CLAUDE_DONE.into()));
    let mut watch = Watch::over(Box::new(procs.clone()));
    assert_eq!(watch.listed(&[], 1_000_000).len(), 1);
    procs.0.lock().unwrap().processes[0].start = 99;
    let act = Act::Type { text: "y".into() };
    let why = watch.pressed("m-41-41", &act).unwrap_err().to_string();
    assert_eq!(why, "the pane is gone");
}

#[test]
fn an_agent_with_no_terminal_is_working_while_it_uses_the_processor() {
    let procs = Procs::default();
    headless(&procs, 60, 1, "/srv/a", "codex exec");
    let mut watch = Watch::over(Box::new(procs.clone()));
    let mut at = |ms| {
        let line = watch.listed(&[], ms).remove(0);
        (line.state, line.since)
    };
    assert_eq!(at(1_000_000), (State::Idle, 0));
    procs.0.lock().unwrap().cpu.insert(60, 100);
    assert_eq!(at(1_001_000), (State::Working, 1001));
    assert_eq!(at(1_010_999), (State::Working, 1001));
    assert_eq!(at(1_011_000), (State::Idle, 1011));
}

#[test]
fn an_agent_another_watcher_reports_is_listed_once() {
    let procs = Procs::default();
    headless(&procs, 60, 1, "/srv/a", "codex exec");
    let mut watch = Watch::over(Box::new(procs));
    let told = |task: &str| crate::Reported {
        program: "codex".into(),
        folder: "/srv/a".into(),
        task: task.into(),
        since: 5_000,
    };
    watch.told(vec![told("t1"), told("t2")]);
    let lines = watch.listed(&[], 1_000_000);
    let ids: Vec<&str> = lines.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, ["p-60-60", "h-t2"]);
    assert!(!lines[1].send);
}
