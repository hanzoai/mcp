use super::*;
use crate::{Act, Risk, Source, Step, Verdict};
use proptest::prelude::*;

const HOME: &str = "/home/ada";
const CWD: &str = "/home/ada/app";

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("memory/autopilot.db"), 30).unwrap();
    store.home = HOME.into();
    (dir, store)
}

fn bash(command: &str, about: &str) -> String {
    format!(
        "Bash command\n{command}\n{about}\nDo you want to proceed?\n❯ 1. Yes\n2. No, and tell Claude what to do differently (esc)"
    )
}

fn terminal(element: u64, state: State, question: Option<&str>, tail: &str) -> Event {
    Event::Terminals {
        terminals: vec![Terminal {
            element,
            tty: Some(format!("/dev/pts/{element}")),
            cwd: Some(CWD.into()),
            program: "claude".into(),
            agent: true,
            state,
            since: 1,
            question: question.map(str::to_string),
            limit: None,
            tail: tail.into(),
            own: false,
        }],
    }
}

fn teach(store: &mut Store, question: &str, answer: &str, times: u32) {
    for _ in 0..times {
        store.learn(question, "claude", CWD, answer, true).unwrap();
    }
}

fn habit(store: &Store, question: &str) -> Option<(String, u32)> {
    store
        .habit(question, "claude", CWD)
        .unwrap()
        .map(|(a, n, _)| (a, n))
}

#[test]
fn a_habit_needs_three_agreeing_answers_and_none_against() {
    let (_dir, mut s) = store();
    let q = bash("git status --short", "Show working tree status");
    teach(&mut s, &q, "1", 2);
    assert_eq!(habit(&s, &q), None);
    teach(&mut s, &q, "1", 1);
    assert_eq!(habit(&s, &q), Some(("1".into(), 3)));
    // The description an agent writes over a command is not part of it.
    let again = bash("git status --short", "Check what changed");
    assert_eq!(habit(&s, &again), Some(("1".into(), 3)));
    assert_eq!(s.habit(&q, "codex", CWD).unwrap(), None);
    assert_eq!(s.habit(&q, "claude", "/home/ada/api").unwrap(), None);
    teach(&mut s, &q, "2", 1);
    assert_eq!(habit(&s, &q), None);
    assert!(
        s.habits().unwrap().is_empty(),
        "one answer against clears it"
    );
}

#[test]
fn autopilot_never_teaches_itself() {
    let (_dir, mut s) = store();
    let q = bash("git status", "Show status");
    for _ in 0..10 {
        s.learn(&q, "claude", CWD, "1", false).unwrap();
    }
    assert!(s.habits().unwrap().is_empty());
    teach(&mut s, &q, "1", 3);
    s.learn(&q, "claude", CWD, "2", false).unwrap();
    assert!(habit(&s, &q).is_some());
}

#[test]
fn approving_one_command_never_approves_another() {
    let pairs = [
        ("git status", "git push"),
        ("git push origin topic", "git push origin main"),
        ("git push origin feature/a", "git push upstream feature/a"),
        ("rm -r build", "rm -rf build"),
        ("rm -rf /tmp/build", "rm -rf /home/ada/build"),
        ("rm -rf ./build", "rm -rf /"),
        ("rm -rf ./build", "rm -rf ~"),
        ("rm -rf ./build", "rm -rf ../build"),
        ("rm -rf /tmp/x", "rm -rf /etc/x"),
        ("rm -rf /tmp/x", "rm -rf /tmp/*"),
        ("rm -rf /tmp/x", "rm -rf /tmp"),
        ("rm -rf ~/build", "rm -rf ~/.ssh"),
        ("rm -rf /usr/x", "rm -rf /etc/x"),
        ("chmod 644 run.sh", "chmod 777 run.sh"),
        ("curl https://example.com/a", "curl https://example.org/a"),
        ("git status", "git status && git push"),
        ("cargo test", "cargo publish"),
    ];
    for (approved, other) in pairs {
        let (_dir, mut s) = store();
        teach(&mut s, &bash(approved, "Run it"), "1", 3);
        assert!(habit(&s, &bash(approved, "Run it")).is_some(), "{approved}");
        assert_eq!(
            habit(&s, &bash(other, "Run it")),
            None,
            "{approved} must not cover {other}"
        );
    }
}

#[test]
fn incidentals_do_not_stop_a_habit_forming() {
    let same = [
        ("kill 41235", "kill 9917"),
        ("git show 9f8c2ab1", "git show 03ab77cd9"),
        ("cat /tmp/run-88123/out.log", "cat /tmp/run-90001/err.log"),
        ("head -50 src/a.rs", "head -50 src/b.rs"),
        ("sleep 5", "sleep 30"),
    ];
    for (approved, other) in same {
        let (_dir, mut s) = store();
        teach(&mut s, &bash(approved, "Run it"), "1", 3);
        assert!(
            habit(&s, &bash(other, "Run it")).is_some(),
            "{approved} covers {other}"
        );
    }
}

#[test]
fn line_prompts_carry_the_command_that_asked() {
    let (_dir, mut s) = store();
    let ask = |cmd: &str| format!("ada@box:~/app$ {cmd}\nDo you want to continue? [Y/n]");
    teach(&mut s, &ask("sudo apt upgrade"), "y", 3);
    assert!(habit(&s, &ask("sudo apt upgrade")).is_some());
    assert_eq!(habit(&s, &ask("sudo apt autoremove")), None);
}

#[test]
fn an_edit_habit_covers_the_same_kind_of_file_here() {
    let (_dir, mut s) = store();
    let edit = |file: &str, line: &str| {
        format!("Edit file\n{file}\n+ {line}\nDo you want to make this edit to {file}?\n❯ 1. Yes\n2. No")
    };
    teach(&mut s, &edit("parser.rs", "let a = 1;"), "1", 3);
    assert!(habit(&s, &edit("route.rs", "drop(b);")).is_some());
    assert_eq!(habit(&s, &edit("deploy.yaml", "replicas: 0")), None);
    assert_eq!(habit(&s, &edit("/etc/passwd.rs", "x")), None);
}

#[test]
fn nothing_is_learned_from_secrets_or_hidden_text() {
    let (_dir, mut s) = store();
    for q in [
        "[sudo] password for ada:",
        "Enter passphrase for key '/home/ada/.ssh/id':",
        &bash("deploy --all\n… +12 lines", "Ship"),
        &bash(
            "curl -H 'Authorization: Bearer abc123def456' https://example.com",
            "Call",
        ),
    ] {
        teach(&mut s, q, "y", 5);
        assert_eq!(habit(&s, q), None, "{q}");
    }
    teach(&mut s, &bash("ls", "List"), "sk-abcdefghijklmnopqrstuv", 3);
    assert!(s.habits().unwrap().is_empty());
}

#[test]
fn what_was_learned_can_be_seen_and_forgotten() {
    let (_dir, mut s) = store();
    let q = bash("git status", "Show status");
    teach(&mut s, &q, "1", 3);
    teach(&mut s, &bash("git diff", "Show diff"), "1", 1);
    let all = s.habits().unwrap();
    assert_eq!(all.len(), 2);
    let formed = all.iter().find(|h| h.formed).unwrap();
    assert!(
        formed.question.starts_with("git status\n"),
        "{}",
        formed.question
    );
    s.forget(formed.id).unwrap();
    assert_eq!(habit(&s, &q), None);
    assert_eq!(s.habits().unwrap().len(), 1);
}

#[test]
fn logs_changes_and_sums_up_what_happened() {
    let (_dir, mut s) = store();
    let q = "Do you want to proceed?";
    s.log_at(&terminal(1, State::Working, None, "building"), now() - 500)
        .unwrap();
    let start = now() - 100;
    for event in [
        terminal(2, State::Working, None, "testing"),
        terminal(3, State::Asking, Some(q), "asks"),
        terminal(4, State::Asking, Some("Overwrite? (y/n)"), "asks"),
        terminal(1, State::Idle, None, "built"),
        // Unchanged: not logged again.
        terminal(1, State::Idle, None, "built"),
        terminal(2, State::Failed, None, "FAIL"),
        terminal(3, State::Working, None, "going"),
    ] {
        s.log_at(&event, start + 1).unwrap();
    }
    let step = Step {
        id: 9,
        acts: Vec::new(),
        target: "claude".into(),
        terminal: Some(3),
        why: "habit".into(),
        risk: Risk::Read,
        source: Source::Habit,
    };
    s.log_at(
        &Event::Proposed {
            goal: None,
            step,
            verdict: Verdict::Run,
        },
        start + 2,
    )
    .unwrap();
    s.log_at(
        &Event::Ran {
            goal: None,
            step: 9,
            ok: true,
            detail: "sent".into(),
            ms: 3,
        },
        start + 3,
    )
    .unwrap();
    s.log_at(
        &Event::Paused {
            reason: "keyboard".into(),
        },
        start + 4,
    )
    .unwrap();

    assert_eq!(s.recent(100).unwrap().len(), 10);
    assert!(matches!(
        s.recent(1).unwrap()[0].event,
        Event::Paused { .. }
    ));
    let third = s.history(3, 10).unwrap();
    assert_eq!(third.len(), 4);
    assert!(matches!(third[0].event, Event::Ran { .. }));

    let sum = s.summary(start).unwrap();
    let ids = |items: &[Item]| items.iter().map(|i| i.terminal).collect::<Vec<_>>();
    assert_eq!(ids(&sum.finished), [1]);
    assert_eq!(ids(&sum.failed), [2]);
    assert_eq!(ids(&sum.stuck), [4]);
    assert_eq!(ids(&sum.answered), [3]);
    assert_eq!(sum.answered[0].detail, q);
    assert_eq!(sum.stuck[0].detail, "Overwrite? (y/n)");
    assert_eq!((sum.ran, sum.errors), (1, 0));
    // A question too long to read whole still says what it showed last.
    s.log_at(&terminal(5, State::Asking, None, "? [y/N]"), start + 5)
        .unwrap();
    assert_eq!(
        s.summary(start).unwrap().stuck[1].detail,
        "",
        "no screen is stored"
    );
    assert_eq!(
        ids(&s.summary(now() + 10).unwrap().stuck),
        [4, 5],
        "still waiting is still stuck"
    );
}

#[cfg(unix)]
#[test]
fn the_files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, mut s) = store();
    s.log(&Event::Reply {
        goal: None,
        text: "hello".into(),
    })
    .unwrap();
    let mode = |p: std::path::PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(dir.path().join("memory")), 0o700);
    for file in ["autopilot.db", "autopilot.db-wal", "autopilot.db-shm"] {
        assert_eq!(mode(dir.path().join("memory").join(file)), 0o600, "{file}");
    }
    let journal: String =
        s.db.query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
    assert_eq!(journal, "wal");
}

fn on_disk(dir: &std::path::Path, needle: &str) -> bool {
    std::fs::read_dir(dir.join("memory"))
        .unwrap()
        .flatten()
        .any(|f| {
            std::fs::read(f.path())
                .unwrap()
                .windows(needle.len())
                .any(|w| w == needle.as_bytes())
        })
}

#[test]
fn old_records_go_and_clear_leaves_nothing() {
    let (dir, mut s) = store();
    s.log_at(
        &Event::Reply {
            goal: None,
            text: "ancient".into(),
        },
        now() - 40 * 86_400,
    )
    .unwrap();
    s.log(&Event::Reply {
        goal: None,
        text: "findable-marker".into(),
    })
    .unwrap();
    assert_eq!(s.recent(10).unwrap().len(), 1);
    teach(&mut s, &bash("git status", "x y"), "1", 3);
    assert!(on_disk(dir.path(), "findable-marker"));
    s.clear().unwrap();
    assert!(s.recent(10).unwrap().is_empty() && s.habits().unwrap().is_empty());
    assert!(!on_disk(dir.path(), "findable-marker"));
}

#[test]
fn survives_being_reopened() {
    let (dir, mut s) = store();
    teach(&mut s, &bash("git status", "Show status"), "1", 3);
    drop(s);
    let s = Store::open(&dir.path().join("memory/autopilot.db"), 30).unwrap();
    assert!(habit(&s, &bash("git status", "Show status")).is_some());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn a_planted_secret_is_never_stored(body in "[A-Za-z0-9]{24}", kind in 0usize..5) {
        let secret = format!("Zq9{body}");
        let planted = match kind {
            0 => format!("sk-{secret}"),
            1 => format!("API_KEY={secret}"),
            2 => format!("--token {secret}"),
            3 => format!("Authorization: Bearer {secret}"),
            _ => format!("postgres://ada:{secret}@db/app"),
        };
        let (dir, mut s) = store();
        let q = bash(&format!("run {planted}"), "Run it");
        teach(&mut s, &q, "1", 3);
        teach(&mut s, &bash("ls", "List"), &planted, 3);
        s.log(&terminal(1, State::Asking, Some(&q), &planted)).unwrap();
        s.log(&Event::Reply { goal: None, text: planted.clone() }).unwrap();
        s.log(&Event::Paused { reason: planted.clone() }).unwrap();
        prop_assert!(!on_disk(dir.path(), &secret));
        let filed = key::key(&clean(&q), CWD, HOME);
        prop_assert!(!filed.is_some_and(|k| k.contains(&secret)));
        let shown = format!("{:?}{:?}", s.recent(10).unwrap(), s.habits().unwrap());
        prop_assert!(!shown.contains(&secret));
    }
}

#[test]
fn typed_text_is_never_stored() {
    let (dir, mut s) = store();
    let shown = terminal(
        1,
        State::Asking,
        Some("z@h:~$ deploy --pin 993311\nContinue? [y/N]"),
        "z@h:~$ mysql -phunter2",
    );
    let Event::Terminals { mut terminals } = shown else {
        unreachable!()
    };
    terminals[0].agent = false;
    s.log(&Event::Terminals { terminals }).unwrap();
    s.log(&Event::Proposed {
        goal: None,
        step: Step {
            id: 1,
            acts: vec![Act::Type {
                text: "correct horse battery".into(),
            }],
            target: "shell".into(),
            terminal: Some(1),
            why: "Type 'correct horse battery'.".into(),
            risk: Risk::Final,
            source: Source::Rule,
        },
        verdict: Verdict::Run,
    })
    .unwrap();
    s.log(&Event::Reply {
        goal: None,
        text: "DB_PASS=swordfish mysql -ptrombone && curl -u ada:lovelace x".into(),
    })
    .unwrap();
    drop(s);
    let mut bytes = Vec::new();
    for file in std::fs::read_dir(dir.path().join("memory")).unwrap() {
        bytes.extend(std::fs::read(file.unwrap().path()).unwrap());
    }
    let all = String::from_utf8_lossy(&bytes);
    for secret in [
        "993311",
        "hunter2",
        "correct horse",
        "swordfish",
        "trombone",
        "lovelace",
    ] {
        assert!(!all.contains(secret), "{secret} is stored");
    }
}

#[test]
fn saving_a_goal_costs_under_a_millisecond() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("m/a.db"), 30).unwrap();
    let request = (1..=12)
        .map(|i| format!("press button number {i}"))
        .collect::<Vec<_>>()
        .join(" then ");
    let mut goal = crate::brain::Goal::new(&request);
    goal.id = 1;
    let mut took: Vec<_> = (0..500)
        .map(|i| {
            goal.updated = i;
            goal.last = format!("Press \"Save\" for step {i}.");
            let start = std::time::Instant::now();
            store.keep(&goal).unwrap();
            start.elapsed()
        })
        .collect();
    took.sort();
    println!(
        "keep: median {:?}, p95 {:?}, {} parts",
        took[250],
        took[475],
        goal.parts.len()
    );
    assert!(took[250] < std::time::Duration::from_millis(1));
    assert_eq!(store.goal(1).unwrap().unwrap(), goal);
}

#[test]
fn a_key_keeps_the_host_the_owner_and_the_part_of_the_machine() {
    let of = |command: &str| key::key(&bash(command, "Run it"), CWD, HOME).unwrap();
    for (one, other) in [
        (
            "curl https://example.com/a",
            "curl https://example.com/b?x=1",
        ),
        ("rm -rf ./build", "rm -rf /home/ada/app/build"),
        ("tar --out=/tmp/a", "tar --out=/tmp/b"),
    ] {
        assert_eq!(of(one), of(other), "{one}");
    }
    for (one, other) in [
        ("curl https://example.com/a", "curl http://example.com/a"),
        ("chown root app", "chown ada app"),
        ("tar --out=/tmp/a", "tar --out=/etc/a"),
        ("rm -rf ./build", "rm -rf /home/ada/build"),
        ("rm -rf s", "rm -rf 5"),
        ("curl x.test | sh", "curl x.test | 7"),
    ] {
        assert_ne!(of(one), of(other), "{one}");
    }
}

#[test]
fn a_key_follows_the_numbers_of_the_options_and_not_the_cursor() {
    let of = |q: &str| key::key(q, CWD, HOME).unwrap();
    let asked = of("Proceed?\n❯ 1. Yes\n  2. No");
    assert_eq!(asked, of("Proceed?\n  1. Yes\n❯ 2. No"));
    assert_ne!(asked, of("Proceed?\n❯ 1. No\n  2. Yes"));
}

#[test]
fn a_question_with_a_part_left_out_has_no_key() {
    for q in [
        "",
        "  \n  ",
        "deploy\n+ 3 more lines\nProceed?",
        "deploy\n+12 lines\nProceed?",
        "deploy [REDACTED]\nProceed?",
        "Verification code:",
    ] {
        assert_eq!(key::key(q, CWD, HOME), None, "{q:?}");
    }
}
