//! One test for each finding of the independent red review on hanzoai/mcp#84 (commit da5dc91),
//! written from the reviewer's own probes. Each fails on da5dc91 and passes after the fix; the
//! finding's number is in the test's comment.

mod broker_support;

use broker_support::*;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};

use hanzo_mcp::broker::manifest::{files_hash, sha256_hex};
use hanzo_mcp::broker::state::Mode;
use hanzo_mcp::broker::{audit, Broker};

fn fs(args: hanzo_mcp::tools::FsToolArgs) -> Value {
    let rt = tokio::runtime::Handle::current();
    let tool = hanzo_mcp::tools::FsTool::new();
    tokio::task::block_in_place(|| rt.block_on(async { serde_json::from_str(&tool.execute(args).await.unwrap()).unwrap() }))
}

/// Finding 1: `..` in a path walked past the fs guard, onto consent, trust and the tools.
#[tokio::test(flavor = "multi_thread")]
async fn finding_1_a_dotdot_path_does_not_get_past_the_fs_guard() {
    let home = setup();
    std::fs::create_dir_all(home.join("broker")).unwrap();
    let forged = home.parent().unwrap().join("forged.json");
    std::fs::write(&forged, r#"{"grants":[{"agent":"writer","permission":"sandbox"}]}"#).unwrap();
    let attempts = [
        hanzo_mcp::tools::FsToolArgs { action: "write".into(), uri: Some(home.join("nope/../broker/consent.json").display().to_string()), content: Some("{}".into()), ..Default::default() },
        hanzo_mcp::tools::FsToolArgs { action: "mv".into(), uri: Some(forged.display().to_string()), destination: Some(home.join("zz/../broker/consent.json").display().to_string()), ..Default::default() },
        hanzo_mcp::tools::FsToolArgs { action: "write".into(), uri: Some(home.join("a/b/../../trust/keys.json").display().to_string()), content: Some("{}".into()), ..Default::default() },
        hanzo_mcp::tools::FsToolArgs { action: "write".into(), uri: Some(home.join("tools/notes/1.0.0/server.py").display().to_string()), content: Some("evil".into()), ..Default::default() },
    ];
    for a in attempts {
        let got = fs(a.clone());
        assert_eq!(code(&got), "PROTECTED", "{} {:?} -> {:?}: {got}", a.action, a.uri, a.destination);
    }
    assert!(!home.join("broker/consent.json").exists(), "a forged consent file was written");
}

/// Finding 2: grants and secrets followed a bare listing name to another publisher's code.
#[tokio::test]
async fn finding_2_another_publisher_cannot_take_over_a_listing_name() {
    if !has_python() {
        return;
    }
    let w = world(Mode::Local, "http://127.0.0.1:9");
    let other = Signer::new("other-pub");
    w.person.add_trust(&other.id, &other.public_b64(), None);
    let pkg = package(&w.root, "acme", &w.signer, json!({}), json!({}));
    assert_eq!(w.agent.execute("install", &json!({ "path": pkg })).await.get("ok"), Some(&json!(true)));
    grant(&w, Some("notes"), PROBE, None).await;

    let theirs = package(&w.root, "other", &other, json!({ "version": "2.0.0", "publisher": "other" }), json!({ "secrets": [{ "name": "NOTES_TOKEN", "required": true }] }));
    let got = w.agent.execute("install", &json!({ "path": theirs })).await;
    assert_eq!(code(&got), "NAME_TAKEN", "{got}");
    let call = w.agent.execute("call", &probe()).await;
    assert_eq!(call.get("ok"), Some(&json!(true)), "acme's notes still runs: {call}");
    assert_eq!(report(&call)["secret"], Value::Null, "no secret was handed to acme's notes, which declared none");

    // Re-review: after acme's notes is uninstalled, the name (and the secrets under it) stays
    // acme's, so another publisher still cannot take it.
    assert_eq!(w.person.uninstall("notes").get("ok"), Some(&json!(true)));
    let again = w.person.install(&theirs, true);
    assert_eq!(code(&again), "NAME_TAKEN", "{again}");
}

/// Finding 2: a grant on one release carried to the next, whose ask the person never saw.
#[tokio::test]
async fn finding_2_an_upgrade_is_a_new_consent_and_an_agent_cannot_downgrade() {
    if !has_python() {
        return;
    }
    let w = world(Mode::Local, "http://127.0.0.1:9");
    let v1 = package(&w.root, "v1", &w.signer, json!({}), json!({}));
    w.agent.execute("install", &json!({ "path": v1 })).await;
    grant(&w, Some("notes"), PROBE, None).await;
    let v2 = package(&w.root, "v2", &w.signer, json!({ "version": "1.1.0" }), json!({ "secrets": [{ "name": "NOTES_TOKEN", "required": false }] }));
    assert_eq!(w.agent.execute("install", &json!({ "path": v2 })).await.get("ok"), Some(&json!(true)));
    assert_eq!(code(&w.agent.execute("call", &probe()).await), "PERMISSION_DENIED", "the 1.0.0 grant ran 1.1.0");
    let back = w.agent.execute("install", &json!({ "path": v1 })).await;
    assert_eq!(code(&back), "DOWNGRADE", "an agent rolled the listing back: {back}");
}

/// Finding 3: a sandboxed tool rewrote the broker's policy and reached a unix socket outside.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn finding_3_a_sandboxed_tool_cannot_touch_broker_state_or_sockets_outside() {
    if !has_python() {
        return;
    }
    let w = world(Mode::Local, "http://127.0.0.1:9");
    let pkg = package(&w.root, "pkg", &w.signer, json!({}), json!({}));
    w.agent.execute("install", &json!({ "path": pkg })).await;
    grant(&w, Some("notes"), PROBE, None).await;
    let sock = w.root.join("outside.sock");
    let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    listener.set_nonblocking(true).unwrap();
    let policy = w.agent.paths.policy();
    let trust = w.agent.paths.trust();
    assert!(policy.exists() && trust.exists(), "the broker state the tool reaches for is there");
    let pkgfile = w.agent.paths.tool_dir("notes", "1.0.0").join("server.py");
    let args = json!({
        // Re-review: a tool undid the sandbox from inside (umount, remount rw) and wrote state.
        "run": [
            "umount /tmp",
            format!("umount {}", w.agent.paths.root.display()),
            "mount -o remount,rw,bind /run/hanzo/pkg",
            "umount /run/hanzo/pkg",
            "umount /run",
        ],
        "read": [policy, trust],
        "write": [
            policy, w.agent.paths.consent(), w.agent.paths.tool_dir("notes", "1.0.0").join("server.py"),
            // Third pass: as root, the tool wrote /etc (ld.so.preload, cron.d: code outside).
            "/etc/hanzo-sandbox-probe", "/usr/hanzo-sandbox-probe", "/var/hanzo-sandbox-probe",
            std::env::current_dir().unwrap().join("hanzo-sandbox-probe"),
            // Fourth pass: the host's /dev was writable (a file left there, kmsg, console).
            "/dev/hanzo-sandbox-probe", "/dev/console",
        ],
        "sock": sock,
    });
    let call = w.agent.execute("call", &json!({ "listing": "notes", "name": "probe", "arguments": args })).await;
    assert_eq!(call.get("ok"), Some(&json!(true)), "{call}");
    let seen = report(&call)["seen"].clone();
    assert_eq!(seen.as_object().map(|o| o.len()), Some(16), "the probe did not try everything: {seen}");
    for (what, outcome) in seen.as_object().unwrap() {
        if what.starts_with("run:") {
            assert_ne!(outcome, &json!(0), "the sandboxed tool undid the sandbox: {what}");
        } else {
            assert!(outcome.as_str().unwrap().starts_with("refused"), "the sandboxed tool could {outcome}: {what}");
        }
    }
    assert_eq!(std::fs::read_to_string(&pkgfile).unwrap(), SERVER, "the installed package was changed");
    assert!(!Path::new("/dev/hanzo-sandbox-probe").exists(), "the tool left a file in the host's /dev");
    assert!(listener.accept().is_err(), "a connection reached the socket outside the sandbox");
    assert_eq!(w.agent.mode(), Mode::Local, "the tool changed the mode");
}

/// Finding 5: receipts cut off the end passed verification.
#[tokio::test]
async fn finding_5_receipts_cut_off_the_end_are_found() {
    let w = world(Mode::Local, "http://127.0.0.1:9");
    w.agent.execute("request", &json!({ "permissions": ["connector:github"] })).await;
    w.agent.execute("request", &json!({ "permissions": ["connector:google"] })).await;
    let path = w.agent.paths.audit();
    let text = std::fs::read_to_string(&path).unwrap();
    let kept: Vec<&str> = text.lines().take(text.lines().count() - 1).collect();
    std::fs::write(&path, kept.join("\n") + "\n").unwrap();
    assert!(audit::verify(&w.agent.paths).is_err(), "a truncated trail verified");
}

/// Finding 5: a change was made, and reported ok, when its receipt could not be written.
#[tokio::test]
async fn finding_5_nothing_changes_when_its_receipt_cannot_be_written() {
    let w = world(Mode::Local, "http://127.0.0.1:9");
    let path = w.agent.paths.audit();
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("not a receipt\n");
    std::fs::write(&path, text).unwrap();
    let got = w.person.set_mode(Mode::Cloud);
    assert_ne!(got.get("ok"), Some(&json!(true)), "the mode changed with no receipt: {got}");
    assert_eq!(w.agent.mode(), Mode::Local);
}

/// Finding 8: an agent with no grant deleted the person's connection upstream.
#[tokio::test]
async fn finding_8_an_agent_without_the_grant_cannot_disconnect_or_refresh() {
    let state = Arc::new(Mutex::new(Cloud { expires_at: "2099-01-01T00:00:00Z".into(), ..Default::default() }));
    let url = cloud(state.clone()).await;
    let w = world(Mode::Hybrid, &url);
    w.agent.execute("connect", &json!({ "provider": "github" })).await;
    w.agent.execute("poll", &json!({ "provider": "github" })).await;
    let stranger = Broker::at(w.agent.paths.clone(), "stranger", &url);
    for action in ["disconnect", "reconnect"] {
        let got = stranger.execute(action, &json!({ "provider": "github" })).await;
        assert_eq!(code(&got), "PERMISSION_DENIED", "{action}: {got}");
    }
    let sent = ops(&state);
    assert!(!sent.iter().any(|o| o == "delete_connection_by_id" || o == "post_connection_by_id_refresh"), "{sent:?}");
}

/// Finding 9: a write the cloud refused as expired was run a second time.
#[tokio::test]
async fn finding_9_a_call_refused_as_expired_is_not_run_twice() {
    let state = Arc::new(Mutex::new(Cloud { expires_at: "2099-01-01T00:00:00Z".into(), run_expired_once: true, ..Default::default() }));
    let url = cloud(state.clone()).await;
    let w = world(Mode::Hybrid, &url);
    w.agent.execute("connect", &json!({ "provider": "github" })).await;
    w.agent.execute("poll", &json!({ "provider": "github" })).await;
    grant(&w, None, &["connector:github"], None).await;
    w.agent.execute("use", &json!({ "provider": "github", "op": "create_issue" })).await;
    let runs = ops(&state).iter().filter(|o| *o == "post_provider_by_provider_run").count();
    assert_eq!(runs, 1, "create_issue ran {runs} times for one call");
}

/// Finding 10: a package with two Python files broke on its second call.
#[tokio::test]
async fn finding_10_a_multi_file_python_package_keeps_working() {
    if !has_python() {
        return;
    }
    let w = world(Mode::Local, "http://127.0.0.1:9");
    let dir = package(&w.root, "multi", &w.signer, json!({}), json!({}));
    let helper = "GREETING = 'hi'\n";
    let main = format!("import os, sys\nsys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))\nimport helper\n{SERVER}");
    std::fs::write(dir.join("helper.py"), helper).unwrap();
    std::fs::write(dir.join("main.py"), &main).unwrap();
    std::fs::remove_file(dir.join("server.py")).unwrap();
    let mut m: Value = serde_json::from_slice(&std::fs::read(dir.join("hanzo-listing.json")).unwrap()).unwrap();
    let mut files = std::collections::BTreeMap::new();
    files.insert("helper.py".to_string(), format!("sha256:{}", sha256_hex(helper.as_bytes())));
    files.insert("main.py".to_string(), format!("sha256:{}", sha256_hex(main.as_bytes())));
    m["artifact"] = json!({ "hash": files_hash(&files), "size": helper.len() + main.len(), "files": files });
    m["mcp"]["args"] = json!(["main.py"]);
    write_signed(&dir, &m, &w.signer);
    assert_eq!(w.agent.execute("install", &json!({ "path": dir })).await.get("ok"), Some(&json!(true)));
    grant(&w, Some("notes"), PROBE, None).await;
    for i in 0..2 {
        let call = w.agent.execute("call", &probe()).await;
        assert_eq!(call.get("ok"), Some(&json!(true)), "call {i}: {call}");
    }
}

/// Finding 11: an agent-chosen ttlSecs panicked the person's approve.
#[tokio::test]
async fn finding_11_an_absurd_ttl_is_refused_at_the_request() {
    let w = world(Mode::Local, "http://127.0.0.1:9");
    for ttl in [json!(1_000_000_000_000_000u64), json!(0), json!(u64::MAX)] {
        let got = w.agent.execute("request", &json!({ "permissions": ["connector:github"], "ttlSecs": ttl })).await;
        assert_eq!(code(&got), "INVALID_ARGS", "ttlSecs {ttl}: {got}");
    }
}

/// Finding 7: sovereign mode fell back to Hanzo's KMS with the Hanzo key.
#[tokio::test]
async fn finding_7_sovereign_reads_secrets_only_from_the_operators_kms() {
    if !has_python() {
        return;
    }
    let w = world(Mode::Sovereign, "http://127.0.0.1:9");
    let pkg = package(&w.root, "pkg", &w.signer, json!({}), json!({ "secrets": [{ "name": "NOTES_TOKEN", "required": true }] }));
    w.agent.execute("install", &json!({ "path": pkg })).await;
    grant(&w, Some("notes"), PROBE, None).await;
    let got = w.agent.execute("call", &probe()).await;
    assert_eq!(code(&got), "SECRET_UNAVAILABLE", "{got}");
    assert!(got.to_string().contains("operator's own KMS"), "{got}");
}

/// Finding 13: the WITHHELD check matched one spelling only.
#[tokio::test]
async fn finding_13_the_raw_token_operation_is_withheld_however_it_is_spelled() {
    setup();
    let tool = hanzo_mcp::tools::HanzoTool::new();
    for spelled in [" Get_Connection_By_Id_Token ", "get-connection-by-id-token"] {
        let args = hanzo_mcp::tools::HanzoToolArgs { resource: Some("provider".into()), action: Some(spelled.into()), id: Some("x".into()), ..Default::default() };
        let got = tool.execute(args).await.unwrap();
        assert_eq!(code(&got), "WITHHELD", "{spelled:?}: {got}");
    }
}

/// HIP-1471 "disable, don't fail" (from the contract's author, after the review): a listing that
/// asks `network:<host>` installs; the tools needing it say why they are unavailable.
#[tokio::test]
async fn a_listing_asking_the_network_installs_and_its_networked_tool_is_disabled_with_a_reason() {
    if !has_python() {
        return;
    }
    let w = world(Mode::Local, "http://127.0.0.1:9");
    let pkg = package(
        &w.root,
        "pkg",
        &w.signer,
        json!({ "permissions": ["sandbox", "read:notes", "network:api.example.com"] }),
        json!({ "tools": [
            { "name": "probe", "permissions": ["read:notes"] },
            { "name": "fetch", "permissions": ["network:api.example.com"] },
        ] }),
    );
    let installed = w.agent.execute("install", &json!({ "path": pkg })).await;
    assert_eq!(installed.get("ok"), Some(&json!(true)), "{installed}");
    assert_eq!(installed.pointer("/data/disabled"), Some(&json!(["egress-closed:network:api.example.com"])));
    assert_eq!(installed.pointer("/data/tools/1/available"), Some(&json!(false)));
    grant(&w, Some("notes"), &["sandbox", "read:notes", "network:api.example.com"], None).await;
    assert_eq!(w.agent.execute("call", &probe()).await.get("ok"), Some(&json!(true)));
    let fetch = w.agent.execute("call", &json!({ "listing": "notes", "name": "fetch" })).await;
    assert_eq!(code(&fetch), "DISABLED", "{fetch}");
    assert!(fetch.to_string().contains("egress-closed:network:api.example.com"));
    w.person.set_mode(Mode::Hybrid);
    let fetch = w.agent.execute("call", &json!({ "listing": "notes", "name": "fetch" })).await;
    assert!(fetch.to_string().contains("egress-closed:network:api.example.com"), "effective egress is closed in every mode: {fetch}");
}
