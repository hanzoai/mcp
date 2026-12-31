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
