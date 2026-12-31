use super::stub::{ok, Reply, Stub};
use super::*;
use crate::{Rect, Role, State};
use serde_json::json;
use std::sync::Arc;
use std::time::Instant;

fn element(id: u64, role: Role, name: &str) -> Element {
    Element {
        id,
        role,
        name: name.into(),
        value: None,
        rect: Rect {
            x: 10 * id as i32,
            y: 10,
            w: 8,
            h: 8,
        },
        window: 1,
        pid: 100,
        enabled: true,
        focused: false,
        showing: true,
        secret: false,
        on: None,
        within: Vec::new(),
    }
}

fn terminal(element: u64, program: &str, question: Option<&str>) -> Terminal {
    Terminal {
        element,
        tty: Some(format!("/dev/pts/{element}")),
        cwd: Some(format!("/home/z/work/{program}-repo")),
        program: program.into(),
        agent: program != "zsh",
        state: if question.is_some() {
            State::Asking
        } else {
            State::Idle
        },
        since: 0,
        question: question.map(str::to_string),
        limit: None,
        tail: question.unwrap_or("$ ").into(),
        own: false,
    }
}

const ASKS: &str = "Bash command\n cargo build\nDo you want to proceed?\n❯ 1. Yes\n  2. Yes, and don't ask again\n  3. No";

fn screen() -> Screen {
    let window = Window {
        id: 1,
        pid: 100,
        app: "calculator".into(),
        title: "Calculator".into(),
        rect: Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
        focused: true,
    };
    let names = [
        "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "+", "=", "Clear", "Save", "Save",
    ];
    Screen {
        window: Some(window.clone()),
        windows: vec![window],
        elements: names
            .iter()
            .enumerate()
            .map(|(i, n)| element(i as u64 + 1, Role::Button, n))
            .collect(),
        terminals: vec![terminal(50, "codex", Some(ASKS)), terminal(51, "zsh", None)],
        size: (1920, 1080),
        menus: Menus::default(),
    }
}

fn brain(local: &str, remote: &str, cloud: bool) -> Brain {
    let config = Config {
        local: local.into(),
        remote: remote.into(),
        cloud,
        token: Arc::new(|local| Some(if local { "here-token" } else { "there-token" }.into())),
    };
    let brain = Brain::new(config).expect("brain");
    // A fixed set of installed applications, whatever this machine has.
    let dir = tempfile::tempdir().expect("dir");
    for name in ["Calculator", "Safari"] {
        std::fs::write(
            dir.path().join(format!("{name}.desktop")),
            format!("[Desktop Entry]\nType=Application\nName={name}\nExec={name}\n"),
        )
        .expect("write");
    }
    *brain.apps.lock().expect("apps") = Some(apps::Apps::new(vec![dir.path().to_path_buf()]));
    brain
}

/// Nothing listens here.
const NONE: &str = "http://127.0.0.1:1/v1";

/// Eyes that only take pictures.
struct Pictures<F>(F);

impl<F: FnMut() -> Result<Shot>> Eyes for Pictures<F> {
    fn shot(&mut self) -> Result<Shot> {
        (self.0)()
    }
}

fn plan(brain: &Brain, request: &str) -> Result<Thought> {
    brain.think(
        request,
        &screen(),
        &mut Pictures(|| {
            Ok(Shot {
                w: 100,
                h: 100,
                rgba: vec![255; 40_000],
            })
        }),
    )
}

fn acts(thought: Thought) -> Vec<Act> {
    match thought {
        Thought::Act(plan) => plan.acts,
        other => panic!("{other:?}"),
    }
}

fn keys(chord: &str) -> Act {
    Act::Keys {
        chord: chord.split('+').map(str::to_string).collect(),
    }
}

#[test]
fn splitting() {
    for (request, parts) in [
        (
            "open the calculator and add 2 and 2",
            &["open the calculator", "add 2 and 2"][..],
        ),
        ("type rock and roll", &["type rock and roll"]),
        (
            "type \"open and close\" then press enter",
            &["type \"open and close\"", "press enter"],
        ),
        (
            "tell codex to fix it and run the tests",
            &["tell codex to fix it and run the tests"],
        ),
        ("new tab, scroll down", &["new tab", "scroll down"]),
    ] {
        assert_eq!(split(request), parts, "{request}");
    }
}

#[test]
fn rules_need_no_model() {
    let brain = brain(NONE, NONE, false);
    let press = |id| vec![Act::Press { element: id }];
    assert_eq!(acts(plan(&brain, "press 7").expect("plan")), press(8));
    assert_eq!(
        acts(plan(&brain, "click the clear button").expect("plan")),
        press(13)
    );
    assert_eq!(
        acts(plan(&brain, "add 2 and 2").expect("plan")),
        // This keypad offers "Clear", so a number is still in it.
        [press(13), press(3), press(11), press(3), press(12)].concat()
    );
    assert_eq!(
        acts(plan(&brain, "press ctrl+shift+t").expect("plan")),
        vec![keys("ctrl+shift+t")]
    );
    assert_eq!(
        acts(plan(&brain, "press enter").expect("plan")),
        vec![keys("enter")]
    );
    assert_eq!(
        acts(plan(&brain, "type \"Hello\"").expect("plan")),
        vec![Act::Type {
            text: "Hello".into()
        }]
    );
    assert_eq!(
        acts(plan(&brain, "open Safari").expect("plan")),
        vec![Act::Open {
            target: "Safari".into()
        }]
    );
    assert!(matches!(
        plan(&brain, "open the calculator").expect("plan"),
        Thought::Say(_)
    ));
    assert_eq!(
        acts(plan(&brain, "switch to terminal 2").expect("plan")),
        vec![Act::Reach { element: 51 }]
    );
    assert_eq!(
        acts(plan(&brain, "run ls -la in terminal 2").expect("plan")),
        vec![
            Act::Reach { element: 51 },
            Act::Type {
                text: "ls -la".into()
            },
            keys("enter")
        ]
    );
    assert_eq!(
        acts(plan(&brain, "answer the build question with yes").expect("plan")),
        vec![Act::Reach { element: 50 }, keys("enter")]
    );
    assert_eq!(
        acts(plan(&brain, "answer codex with no").expect("plan")),
        vec![Act::Reach { element: 50 }, keys("escape")]
    );
    assert_eq!(
        acts(plan(&brain, "scroll down 3").expect("plan")),
        vec![Act::Scroll {
            x: 50,
            y: 50,
            lines: -3,
            across: 0
        }]
    );
    assert!(
        matches!(plan(&brain, "press save").expect("plan"), Thought::Ask(_)),
        "two controls with one name"
    );
    let Ok(Thought::Say(said)) = plan(&brain, "what is each terminal doing") else {
        panic!()
    };
    assert!(
        said.contains("terminal 1 (codex in codex-repo): waiting")
            && said.contains("terminal 2 (zsh"),
        "{said}"
    );
    let Ok(Thought::Say(said)) = plan(&brain, "what is my codex tab doing?") else {
        panic!()
    };
    assert!(said.contains("codex") && !said.contains("zsh"), "{said}");
}

#[test]
fn the_rule_path_asks_no_model_and_looks_no_further() {
    let stub = Stub::hanzod("zen7", json!({"id": "c1"}));
    let brain = brain(&stub.url, &stub.url, true);
    let mut screen = screen();
    screen
        .terminals
        .extend((60..68).map(|i| terminal(i, "claude", Some(ASKS))));
    for request in [
        "press 7",
        "add 2 and 2",
        "what is each terminal doing",
        "switch to terminal 2",
        "press enter",
        "scroll down",
    ] {
        let start = Instant::now();
        for _ in 0..200 {
            // Any picture taken fails the test.
            brain
                .think(request, &screen, &mut Pictures(|| unreachable!()))
                .expect("plan");
        }
        assert!(stub.lines().is_empty(), "{request} went to the network");
        let each = start.elapsed() / 200;
        println!("rule {request:?}: {each:?}");
        // A bound on time means something only in an optimized build.
        assert!(
            cfg!(debug_assertions) || each.as_micros() < 1000,
            "{request}: {each:?}"
        );
    }
}

#[test]
fn a_model_chooses_among_the_controls() {
    // Controls are listed in screen order, so "Clear" is the thirteenth.
    let stub = Stub::hanzod("zen7", json!({"id": "c13"}));
    let brain = brain(&stub.url, NONE, false);
    let Thought::Act(plan) = plan(&brain, "wipe the number clear").expect("plan") else {
        panic!()
    };
    assert_eq!(plan.acts, vec![Act::Press { element: 13 }]);
    assert!(
        matches!(&plan.source, Source::Model { name, local: true, .. } if name == "zen7"),
        "{:?}",
        plan.source
    );
    // One token first; this server answers in the longer form, so it is asked
    // that way next.
    let first = &stub.chats()[0].body;
    assert_eq!(first["max_tokens"], 1);
    assert!(first["grammar"]["value"]
        .as_str()
        .is_some_and(|g| g.starts_with("A|B|") && g.ends_with("|0")));
    let body = &stub.chats()[1].body;
    assert_eq!(body["model"], "zen7");
    assert_eq!(body["temperature"], 0);
    assert!(body["max_tokens"].as_u64().is_some_and(|n| n <= 48));
    let allowed = body["response_format"]["json_schema"]["schema"]["properties"]["id"]["enum"]
        .as_array()
        .expect("enum");
    assert!(
        allowed.len() == 16 && allowed.contains(&json!("none")),
        "{allowed:?}"
    );
    assert!(stub.chats()[0]
        .head
        .contains("authorization: bearer here-token"));
    assert!(
        stub.lines()[0].contains("/models"),
        "asked what is loaded first"
    );
}

#[test]
fn a_sure_label_is_taken_and_a_zero_is_kept() {
    for (label, logprob, chats) in [("M", -0.01, 1), ("M", -1.0, 2), ("0", -1.0, 1)] {
        let stub = Stub::on("127.0.0.1", move |request| {
            if request.body["grammar"].is_object() {
                return super::stub::ok(json!({"choices": [{
                    "message": {"content": label},
                    "logprobs": {"content": [{"logprob": logprob}]},
                }]}));
            }
            if request.line.contains("/engine/status") {
                super::stub::ok(json!({"active_models": [{"id": "zen7", "loaded": true}]}))
            } else if request.line.contains("/models") {
                super::stub::ok(json!({"data": [{"id": "zen7", "loaded": true}]}))
            } else {
                super::stub::chat(json!({"id": "c13"}))
            }
        });
        let thought = plan(&brain(&stub.url, NONE, false), "wipe the number clear").expect("plan");
        assert_eq!(stub.chats().len(), chats, "{label} {logprob}");
        assert_eq!(matches!(thought, Thought::Act(_)), label == "M", "{label}");
    }
}

#[test]
fn an_id_outside_the_set_is_never_a_click() {
    let stub = Stub::hanzod("zen7", json!({"id": "c99"}));
    let error = plan(&brain(&stub.url, NONE, false), "do the thing").expect_err("refused");
    assert!(error.to_string().contains("not on the screen"), "{error}");
}

/// With no model, the nearest controls are offered and the reason given.
fn offered(thought: Result<Thought>) -> String {
    match thought {
        Ok(Thought::Ask(text)) => {
            assert!(text.starts_with("Which one: "), "{text}");
            text
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn zen7_is_preferred() {
    let stub = Stub::on("127.0.0.1", |r| {
        assert!(r.line.contains("/models"), "{}", r.line);
        ok(json!({"data": [
            {"id": "qwen", "loaded": true},
            {"id": "zen7-mini", "loaded": true},
            {"id": "zen7", "loaded": true},
            {"id": "zen7-max", "loaded": false},
        ]}))
    });
    assert_eq!(
        brain(&stub.url, NONE, false).model().expect("model").name,
        "zen7"
    );
}

#[test]
fn nothing_is_loaded_by_asking() {
    let idle = Stub::on("127.0.0.1", |r| {
        ok(match r.line.contains("/research/runs") {
            true => json!({"data": [
                {"benchmark": "yesterday", "status": "partial"},
                {"benchmark": "night school", "status": "running"},
            ]}),
            false => json!({"data": [{"id": "zen7", "loaded": false}]}),
        })
    });
    let error = offered(plan(&brain(&idle.url, NONE, false), "do the thing"));
    assert!(
        error.contains("no model is loaded on this computer while \"night school\" runs on it"),
        "{error}"
    );
    let error = offered(plan(&brain(NONE, NONE, false), "do the thing"));
    assert!(
        error.contains("Hanzo is not running on this computer"),
        "{error}"
    );
    assert!(idle.chats().is_empty(), "a chat request would start a load");

    let full = Stub::on("127.0.0.1", |_| Reply {
        status: 503,
        header: None,
        body: json!({"error": {"message": "not enough memory to load zen7: need 24 GiB, 12 free"}}),
    });
    let error = offered(plan(&brain(&full.url, NONE, false), "do the thing"));
    assert!(
        error.contains("503 not enough memory to load zen7: need 24 GiB, 12 free"),
        "{error}"
    );
}

/// A cloud stand-in at an address that is not this computer's.
#[cfg(target_os = "linux")]
fn cloud() -> Stub {
    Stub::on("127.0.0.2", |r| {
        if r.line.contains("/models") {
            ok(json!({"data": [{"id": "gpt-4"}, {"id": "zen7"}]}))
        } else {
            let mut reply = super::stub::chat(json!({"id": "c1", "answer": "yes"}));
            reply.header = Some(("x-hanzo-rung", "nvidia/nemotron-3.5".into()));
            reply
        }
    })
}

#[cfg(target_os = "linux")]
#[test]
fn with_the_cloud_off_nothing_is_sent() {
    let cloud = cloud();
    let idle = Stub::on("127.0.0.1", |_| ok(json!({"data": []})));
    for local in [NONE, idle.url.as_str()] {
        let brain = brain(local, &cloud.url, false);
        offered(plan(&brain, "do the secret thing"));
        offered(plan(&brain, "click the red icon"));
        assert!(brain.answer(&terminal(50, "codex", Some(ASKS))).is_err());
        assert!(brain.model().is_err());
    }
    // A local address that is really elsewhere is the cloud too.
    offered(plan(&brain(&cloud.url, NONE, false), "do the thing"));
    // A redirect from this computer is not followed.
    let away = cloud.url.clone();
    let redirect = Stub::on("127.0.0.1", move |_| Reply {
        status: 307,
        header: Some(("location", format!("{away}/chat/completions"))),
        body: serde_json::Value::Null,
    });
    offered(plan(
        &brain(&redirect.url, &cloud.url, false),
        "do the thing",
    ));
    assert_eq!(cloud.lines(), Vec::<String>::new());
}

#[cfg(target_os = "linux")]
#[test]
fn with_the_cloud_on_the_model_that_ran_is_named() {
    let cloud = cloud();
    let mut brain = brain(NONE, &cloud.url, false);
    brain.set_cloud(true);
    let Thought::Act(plan) = plan(&brain, "do the thing").expect("plan") else {
        panic!()
    };
    assert!(
        matches!(&plan.source, Source::Model { name, local: false, .. } if name == "nvidia/nemotron-3.5"),
        "{:?}",
        plan.source
    );
    assert_eq!(
        cloud.chats()[0].body["model"],
        "zen7",
        "only our own models are asked"
    );
    assert!(cloud.chats()[0].head.contains("bearer there-token"));
}

#[test]
fn a_picture_goes_to_the_vision_model_with_passwords_painted_out() {
    let stub = Stub::hanzod("zen7", json!({"found": true, "x": 20, "y": 30}));
    let brain = brain(&stub.url, NONE, false);
    let mut screen = screen();
    let mut secret = element(30, Role::Field, "Password");
    secret.secret = true;
    secret.rect = Rect {
        x: 0,
        y: 0,
        w: 100,
        h: 100,
    };
    screen.elements = vec![secret];
    let thought = brain
        .think(
            "click the red icon",
            &screen,
            &mut Pictures(|| {
                Ok(Shot {
                    w: 100,
                    h: 100,
                    rgba: vec![255; 40_000],
                })
            }),
        )
        .expect("plan");
    assert_eq!(
        acts(thought),
        vec![Act::Click {
            x: 20,
            y: 30,
            button: Button::Left,
            count: 1
        }]
    );
    let body = &stub.chats()[0].body;
    let url = body["messages"][1]["content"][0]["image_url"]["url"]
        .as_str()
        .expect("image");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(url.trim_start_matches("data:image/png;base64,"))
        .expect("base64");
    let mut reader = png::Decoder::new(bytes.as_slice())
        .read_info()
        .expect("png");
    let mut pixels = vec![0; reader.output_buffer_size()];
    reader.next_frame(&mut pixels).expect("frame");
    assert!(
        pixels.iter().all(|p| *p == 0),
        "the password field is blank"
    );
}

#[test]
fn the_way_to_a_terminal_told_of_is_understood_in_every_language() {
    let brain = brain(NONE, NONE, false);
    let screen = Screen {
        terminals: (50..53).map(|id| terminal(id, "claude", None)).collect(),
        ..screen()
    };
    for lang in 0..lang::codes().len() {
        for (at, t) in screen.terminals.iter().enumerate() {
            let (text, request) = super::terminal::news(lang, at, t);
            assert!(text.starts_with("claude (claude-repo)"), "{text}");
            let there = vec![Act::Reach { element: t.element }];
            let mut eyes = Pictures(|| Err(anyhow!("no picture")));
            let thought = brain.think(&request, &screen, &mut eyes).expect("plan");
            assert_eq!(acts(thought), there, "{request}");
        }
    }
}

/// hanzod whose one-token choice is the line `pick` finds in the question, or
/// none, and which answers every other chat with `answer`.
fn chooser(pick: &'static str, answer: serde_json::Value) -> Stub {
    Stub::on("127.0.0.1", move |r| {
        if r.line.contains("/engine/status") {
            return ok(
                json!({"active_models": [{"id": "zen7", "accepts": ["text", "image"]}]}),
            );
        }
        if r.line.contains("/models") {
            return ok(json!({"data": [{"id": "zen7", "loaded": true}]}));
        }
        if !r.body["grammar"].is_object() {
            return super::stub::chat(answer.clone());
        }
        let user = r.body["messages"][1]["content"].as_str().unwrap_or("");
        let label = user
            .lines()
            .find(|line| line.ends_with(&format!(" {}", json!(pick))))
            .and_then(|line| line.split(' ').next())
            .unwrap_or("0");
        ok(json!({"choices": [{
            "message": {"content": label},
            "logprobs": {"content": [{"logprob": -0.01}]},
        }]}))
    })
}

/// A window of these controls.
fn window_of(elements: Vec<Element>) -> Screen {
    Screen {
        elements,
        terminals: Vec::new(),
        ..screen()
    }
}

/// Eyes with words in the pixels and a blank picture.
struct Read(Vec<Word>);

impl Eyes for Read {
    fn shot(&mut self) -> Result<Shot> {
        Ok(Shot {
            w: 100,
            h: 100,
            rgba: vec![255; 40_000],
        })
    }
    fn words(&mut self) -> Result<Vec<Word>> {
        Ok(self.0.clone())
    }
}

/// Waits for what was asked ahead.
fn settled(brain: &Brain) {
    if let Some(thread) = brain.ahead.lock().expect("ahead").take() {
        thread.join().expect("ahead");
    }
}

fn pictured(request: &super::stub::Request) -> bool {
    request.body["messages"][1]["content"][0]["type"] == "image_url"
}

fn long_text() -> Screen {
    let row = |id: u64, name: &str, x: i32, y: i32| Element {
        rect: Rect { x, y, w: 40, h: 10 },
        ..element(id, Role::Text, name)
    };
    window_of(vec![
        row(1, "Call the dentist about the appointment on Thursday", 0, 0),
        row(2, "10:00", 50, 1),
        row(3, "Send the signed contract for the flat back to the landlord", 0, 20),
        row(4, "14:00", 50, 21),
    ])
}

#[test]
fn what_is_asked_ahead_is_not_asked_again() {
    let stub = chooser("Clear", json!({"answer": "two reminders"}));
    let brain = brain(&stub.url, NONE, false);
    let shown = long_text();
    let question = "what reminders do I have?";
    brain.early(question, &shown, &mut Read(Vec::new()));
    settled(&brain);
    assert_eq!(stub.chats().len(), 1, "asked ahead");
    let thought = brain.think(question, &shown, &mut Read(Vec::new()));
    assert_eq!(thought.expect("answer"), Thought::Say("two reminders".into()));
    assert_eq!(stub.chats().len(), 1, "the answer was there");
    // A control that is named and not showing is chosen ahead too.
    let shown = window_of(vec![element(13, Role::Button, "Clear")]);
    brain.early("press wipe", &shown, &mut Read(Vec::new()));
    settled(&brain);
    assert_eq!(stub.chats().len(), 2);
    let thought = brain.think("press wipe", &shown, &mut Read(Vec::new()));
    assert_eq!(acts(thought.expect("plan")), vec![Act::Press { element: 13 }]);
    assert_eq!(stub.chats().len(), 2, "the choice was there");
    // Other words are another question.
    let _ = brain.think("press erase", &shown, &mut Read(Vec::new()));
    assert_eq!(stub.chats().len(), 3);
}

#[test]
fn what_a_rule_reads_asks_no_model_ahead() {
    let stub = chooser("Clear", json!({}));
    let brain = brain(&stub.url, NONE, false);
    brain.early("press 7", &screen(), &mut Read(Vec::new()));
    settled(&brain);
    assert!(stub.lines().is_empty(), "{:?}", stub.lines());
}

#[test]
fn a_long_list_is_offered_in_batches_and_no_more_than_four() {
    let many: Vec<Element> = (1..=260)
        .map(|i| element(i, Role::Button, &format!("item {i}")))
        .collect();
    let shown = window_of(many);
    let stub = chooser("item 120", json!({"id": "none", "found": false, "x": 0, "y": 0}));
    let thought = brain(&stub.url, NONE, false)
        .think("please frobnicate", &shown, &mut Read(Vec::new()))
        .expect("plan");
    assert_eq!(acts(thought), vec![Act::Press { element: 120 }]);
    assert_eq!(stub.chats().len(), 3, "the third batch holds it");

    let stub = chooser("item 240", json!({"found": false, "x": 0, "y": 0}));
    let thought = brain(&stub.url, NONE, false)
        .think("please frobnicate", &shown, &mut Read(Vec::new()))
        .expect("plan");
    assert!(matches!(thought, Thought::Say(_)), "{thought:?}");
    let lists = stub.chats().iter().filter(|c| !pictured(c)).count();
    assert_eq!(lists, 4, "the first and three more");
}

#[test]
fn lines_read_in_the_window_are_offered_before_a_picture() {
    let shown = window_of(vec![element(1, Role::Button, "Back")]);
    let line = Word {
        text: "Empty the basket".into(),
        rect: Rect {
            x: 20,
            y: 40,
            w: 60,
            h: 10,
        },
    };
    let stub = chooser("Empty the basket", json!({"found": false, "x": 0, "y": 0}));
    let thought = brain(&stub.url, NONE, false)
        .think("please frobnicate", &shown, &mut Read(vec![line.clone()]))
        .expect("plan");
    assert_eq!(
        acts(thought),
        vec![Act::Click {
            x: 50,
            y: 45,
            button: Button::Left,
            count: 1
        }]
    );
    assert!(!stub.chats().iter().any(pictured), "no picture was needed");

    // Where no line answers either, the picture is looked at.
    let stub = chooser("nothing", json!({"found": true, "x": 5, "y": 6}));
    let thought = brain(&stub.url, NONE, false)
        .think("please frobnicate", &shown, &mut Read(vec![line]))
        .expect("plan");
    assert_eq!(
        acts(thought),
        vec![Act::Click {
            x: 5,
            y: 6,
            button: Button::Left,
            count: 1
        }]
    );
    let chats = stub.chats();
    assert_eq!(chats.iter().position(pictured), Some(chats.len() - 1));
    assert_eq!(chats.len(), 3, "controls, lines, picture");
}

#[test]
fn a_question_is_answered_from_the_text_when_there_is_enough() {
    let stub = chooser("", json!({"answer": "yes"}));
    let brain = brain(&stub.url, NONE, false);
    let ask = |screen: &Screen, question: &str| {
        brain
            .think(question, screen, &mut Read(Vec::new()))
            .expect("answer");
        let last = stub.chats().pop().expect("chat");
        (pictured(&last), last.body["messages"][1]["content"].clone())
    };
    let (picture, text) = ask(&long_text(), "what is at 10?");
    assert!(!picture);
    let text = text.as_str().expect("text");
    assert!(
        text.contains("\"Call the dentist about the appointment on Thursday, 10:00\" text"),
        "{text}"
    );
    assert!(ask(&long_text(), "what colour is the icon?").0, "looks");
    assert!(ask(&window_of(Vec::new()), "what is this?").0, "no text");
}

#[test]
fn a_picture_is_sent_no_wider_than_1440() {
    let wide = Shot {
        w: 2880,
        h: 1800,
        rgba: vec![200; 2880 * 1800 * 4],
    };
    let small = narrowed(wide);
    assert_eq!((small.w, small.h), (1440, 900));
    assert_eq!(small.rgba.len(), 1440 * 900 * 4);
    assert!(small.rgba.iter().all(|c| *c == 200));
    let kept = narrowed(Shot {
        w: 100,
        h: 50,
        rgba: vec![1; 20_000],
    });
    assert_eq!((kept.w, kept.h), (100, 50));
}

#[test]
fn twins_a_model_picks_among_are_settled_as_a_rules_are() {
    let pair = |name: &str| {
        window_of(vec![
            element(1, Role::Button, name),
            element(2, Role::Button, name),
        ])
    };
    let stub = chooser("Expand", json!({}));
    let thought = brain(&stub.url, NONE, false)
        .guess("please frobnicate", &pair("Expand"), &mut Read(Vec::new()), 0)
        .expect("plan");
    let Pick::Twins(plans) = thought else {
        panic!("{thought:?}")
    };
    let pressed: Vec<_> = plans.into_iter().flat_map(|p| p.acts).collect();
    assert_eq!(
        pressed,
        vec![Act::Press { element: 1 }, Act::Press { element: 2 }]
    );
    let stub = chooser("Delete", json!({}));
    let thought = brain(&stub.url, NONE, false)
        .guess("please frobnicate", &pair("Delete"), &mut Read(Vec::new()), 0)
        .expect("plan");
    assert!(matches!(thought, Pick::Which(_)), "{thought:?}");
}

#[test]
fn what_was_said_before_is_forgotten_after_a_minute_without_use() {
    let brain = brain(NONE, NONE, false);
    let again = || {
        brain
            .decide("do it again", &screen(), &mut Read(Vec::new()))
            .0
    };
    let scroll = || brain.decide("scroll down", &screen(), &mut Read(Vec::new()));
    scroll();
    assert!(matches!(again(), rules::Out::Act { .. }));
    scroll();
    let past = Instant::now().checked_sub(Duration::from_secs(61));
    *brain.used.lock().expect("used") = past.expect("a minute ago");
    assert!(matches!(again(), rules::Out::Unknown { .. }));
}

#[test]
fn an_answer_is_computed_once_and_a_failure_is_not_kept() {
    let stub = chooser("", json!({"answer": "yes"}));
    let held = brain(&stub.url, NONE, false);
    for _ in 0..3 {
        held.think("what is at 10?", &long_text(), &mut Read(Vec::new()))
            .expect("answer");
    }
    assert_eq!(stub.chats().len(), 1);
    // An answer in no readable form is asked for again.
    let stub = Stub::on("127.0.0.1", |r| {
        if r.line.contains("/models") {
            ok(json!({"data": [{"id": "zen7", "loaded": true}]}))
        } else {
            ok(json!({"choices": [{"message": {"content": "{"}}]}))
        }
    });
    let held = brain(&stub.url, NONE, false);
    for _ in 0..2 {
        assert!(held
            .think("what is at 10?", &long_text(), &mut Read(Vec::new()))
            .is_err());
    }
    assert_eq!(stub.chats().len(), 2);
}

#[test]
fn words_for_a_password_field_are_known_for_what_they_are() {
    let brain = brain(NONE, NONE, false);
    let blank = Screen::default();
    assert!(brain.secret("type hunter2 into the password field", &blank));
    assert!(!brain.secret("type hunter2 into the name field", &blank));
    assert!(!brain.secret("press the password button", &blank));
}
