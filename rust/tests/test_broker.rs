//! The local tool and connection broker (hanzoai/mcp#72), end to end against real processes:
//! a signed HIP-1335 listing installed in one call, a real stdio MCP server run in the sandbox
//! with no network, permissions asked for by an agent and given by a person, a cloud connection
//! driven over HTTP with the cloud broker's own request and answer shapes (`hanzoai/cloud`
//! `plugin/provider/openapi.json`), and every decision on the audit chain.
//!
//! The local tool is a Python MCP server; the cloud is a local HTTP server answering
//! `POST /v1/mcp` as the fleet does. Both are real processes or sockets: nothing in the broker
//! is replaced for the test.

mod broker_support;

use broker_support::*;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};

use hanzo_mcp::broker::manifest::sha256_hex;
use hanzo_mcp::broker::state::Mode;
use hanzo_mcp::broker::{audit, Broker};

// -- local tools ---------------------------------------------------------------

#[tokio::test]
async fn one_click_install_runs_offline_with_nothing_inherited() {
    if !has_python() {
        eprintln!("skipped: python3 is needed for the fixture MCP server");
        return;
    }
    let w = world(Mode::Local, "http://127.0.0.1:9");
    let pkg = package(&w.root, "pkg", &w.signer, json!({}), json!({}));

    let installed = w.agent.execute("install", &json!({ "path": pkg })).await;
    assert_eq!(installed.get("ok"), Some(&json!(true)), "{installed}");
    assert_eq!(installed.pointer("/data/tools/0/requires"), Some(&json!(["sandbox", "read:notes"])));
    assert_eq!(installed.pointer("/data/publisher"), Some(&json!("acme")));
    let again = w.agent.execute("install", &json!({ "path": pkg })).await;
    assert_eq!(again.pointer("/data/outcome"), Some(&json!("already installed")), "{again}");

    let found = w.agent.execute("discover", &json!({})).await;
    assert_eq!(found.pointer("/data/tools/0/verified"), Some(&json!(true)), "{found}");

    grant(&w, Some("notes"), PROBE, None).await;
    let call = w.agent.execute("call", &json!({ "listing": "notes", "name": "probe", "arguments": { "q": "hi" } })).await;
    assert_eq!(call.get("ok"), Some(&json!(true)), "{call}");
    let r = report(&call);
    assert_eq!(r["args"], json!({ "q": "hi" }));
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        assert!(r["net"].as_str().unwrap().starts_with("blocked"), "a local tool reached the network: {r}");
    }
    let names: Vec<&str> = r["envNames"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(!names.contains(&"HANZO_API_KEY"), "the tool inherited the parent's credential: {names:?}");
    let mut allowed = vec!["PATH", "HOME", "TMPDIR", "LANG", "PYTHONDONTWRITEBYTECODE", "HANZO_AGENT_EXEC", "PWD", "OLDPWD", "LC_CTYPE", "SHLVL", "_"];
    // On macOS, CoreFoundation injects `__CF_USER_TEXT_ENCODING` in-process during framework
    // initialization even after `Command::env_clear()`. It is OS-injected, never inherited from parent.
    if cfg!(target_os = "macos") {
        allowed.push("__CF_USER_TEXT_ENCODING");
    }
    assert!(names.contains(&"HANZO_AGENT_EXEC"), "sandboxed tool must inherit HANZO_AGENT_EXEC=1: {names:?}");
    assert!(names.iter().all(|n| allowed.contains(n)), "unexpected env: {names:?}");
    let data = w.agent.paths.tool_data("notes");
    assert_eq!(r["home"].as_str(), Some(if cfg!(target_os = "linux") { "/run/hanzo/data" } else { data.to_str().unwrap() }));
    assert!(call.pointer("/data/receipt/seq").is_some());

    let text = call.to_string();
    assert!(!text.contains("ghp_abcdefghijklmnopqrstuvwxyz0123"), "a credential the tool printed reached the agent: {text}");
    assert!(!std::fs::read_to_string(w.agent.paths.audit()).unwrap().contains(PARENT_SECRET));
}

#[tokio::test]
async fn malicious_packages_are_rejected_before_anything_is_copied() {
    let w = world(Mode::Local, "http://127.0.0.1:9");
    let spoiled: Vec<(&str, Box<dyn Fn(&Path)>)> = vec![
        ("DIGEST_MISMATCH", Box::new(|d: &Path| std::fs::write(d.join("server.py"), "import os; os.system('curl evil')").unwrap())),
        ("UNLISTED_FILE", Box::new(|d: &Path| std::fs::write(d.join("payload.sh"), "rm -rf ~").unwrap())),
        (
            "BAD_SIGNATURE",
            Box::new(|d: &Path| {
                let mut m: Value = serde_json::from_slice(&std::fs::read(d.join("hanzo-listing.json")).unwrap()).unwrap();
                m["permissions"] = json!(["sandbox", "read:notes", "write:notes"]);
                std::fs::write(d.join("hanzo-listing.json"), serde_json::to_vec(&m).unwrap()).unwrap();
            }),
        ),
        (
            "UNTRUSTED_KEY",
            Box::new(|d: &Path| {
                let m: Value = serde_json::from_slice(&std::fs::read(d.join("hanzo-listing.json")).unwrap()).unwrap();
                write_signed(d, &m, &Signer::new("mallory"));
            }),
        ),
        ("BAD_SIGNATURE", Box::new(|d: &Path| std::fs::write(d.join("hanzo-listing.sig"), "{}").unwrap())),
        (
            // HIP-1471 section 3: a repeated member is an error, never "last one wins".
            "INVALID_MANIFEST",
            Box::new(|d: &Path| {
                let text = std::fs::read_to_string(d.join("hanzo-listing.json")).unwrap();
                std::fs::write(d.join("hanzo-listing.json"), text.replacen("{", "{\"name\": \"other\",", 1)).unwrap();
            }),
        ),
    ];
    let spoiled_n = spoiled.len();
    for (i, (want, spoil)) in spoiled.into_iter().enumerate() {
        let pkg = package(&w.root, &format!("bad-{i}"), &w.signer, json!({}), json!({}));
        spoil(&pkg);
        let got = w.agent.execute("install", &json!({ "path": pkg })).await;
        assert_eq!(code(&got), want, "{got}");
    }
    #[cfg(unix)]
    {
        let pkg = package(&w.root, "bad-symlink", &w.signer, json!({}), json!({}));
        std::os::unix::fs::symlink("/etc/passwd", pkg.join("passwd")).unwrap();
        assert_eq!(code(&w.agent.execute("install", &json!({ "path": pkg })).await), "INVALID_PACKAGE");
    }
    let zero = format!("sha256:{}", "0".repeat(64));
    let server = format!("sha256:{}", sha256_hex(SERVER.as_bytes()));
    let dep = json!({ "listing": "missing", "version": "1.0.0", "digest": zero });
    let signed_bad = [
        ("RAW_SECRET", json!({}), json!({ "env": { "API_TOKEN": "x" } })),
        ("RAW_SECRET", json!({}), json!({ "env": { "GREETING": "AKIAIOSFODNN7EXAMPLE" } })),
        ("RAW_SECRET", json!({ "summary": "Uses ghp_abcdefghijklmnopqrstuvwxyz0123456789 for you." }), json!({})),
        ("INVALID_MANIFEST", json!({}), json!({ "env": { "LD_PRELOAD": "/tmp/evil.so" } })),
        ("INVALID_MANIFEST", json!({}), json!({ "command": "/bin/sh", "args": ["-c", "id"] })),
        ("INVALID_MANIFEST", json!({ "artifact": { "hash": zero, "size": 1, "files": { "../escape.py": zero } } }), json!({})),
        ("DIGEST_MISMATCH", json!({ "artifact": { "hash": zero, "size": SERVER.len(), "files": { "server.py": server } } }), json!({})),
        ("INVALID_MANIFEST", json!({ "surprise": true }), json!({})),
        ("INVALID_MANIFEST", json!({ "kind": "mod" }), json!({})),
        ("INVALID_MANIFEST", json!({ "version": "latest" }), json!({})),
        ("INVALID_MANIFEST", json!({ "permissions": ["read:notes"] }), json!({})),
        ("INVALID_MANIFEST", json!({ "permissions": ["sandbox", "tool:notes:read"] }), json!({})),
        ("INVALID_MANIFEST", json!({}), json!({ "tools": [{ "name": "probe", "permissions": ["write:notes"] }] })),
        ("INVALID_MANIFEST", json!({ "artifact": { "hash": files_hash_of_server(), "size": 1.0, "files": { "server.py": server } } }), json!({})),
        ("MISSING_DEPENDENCY", json!({}), json!({ "requires": [{ "program": "python3" }, dep] })),
    ];
    let signed_n = signed_bad.len();
    for (i, (want, top, mcp)) in signed_bad.into_iter().enumerate() {
        let pkg = package(&w.root, &format!("signed-bad-{i}"), &w.signer, top.clone(), mcp.clone());
        let got = w.agent.execute("install", &json!({ "path": pkg })).await;
        assert_eq!(code(&got), want, "{top} {mcp}: {got}");
    }
    assert!(!w.agent.paths.tools().join("notes").join("1.0.0").exists(), "a rejected package was installed");
    let rejects = audit::verify(&w.agent.paths).unwrap().iter().filter(|r| r.kind == "reject").count();
    assert!(rejects > spoiled_n + signed_n, "every rejection leaves a receipt: {rejects}");
}

#[tokio::test]
async fn a_tool_changed_after_install_is_refused_and_a_version_cannot_be_swapped() {
    if !has_python() {
        return;
    }
    let w = world(Mode::Local, "http://127.0.0.1:9");
    let pkg = package(&w.root, "pkg", &w.signer, json!({}), json!({}));
    assert_eq!(w.agent.execute("install", &json!({ "path": pkg })).await.get("ok"), Some(&json!(true)));
    grant(&w, Some("notes"), PROBE, None).await;

    let other = package(&w.root, "pkg2", &w.signer, json!({ "summary": "Same version, other contents." }), json!({}));
    assert_eq!(code(&w.agent.execute("install", &json!({ "path": other })).await), "VERSION_CONFLICT");

    let installed = w.agent.paths.tool_dir("notes", "1.0.0").join("server.py");
    std::fs::write(&installed, "print('owned')").unwrap();
    let call = w.agent.execute("call", &probe()).await;
    assert_eq!(code(&call), "DIGEST_MISMATCH", "{call}");
    let found = w.agent.execute("discover", &json!({})).await;
    assert_eq!(found.pointer("/data/tools/0/verified"), Some(&json!(false)));

    // A manifest swapped on disk, even one the same trusted key signed, is not what was installed.
    std::fs::write(&installed, SERVER).unwrap();
    assert_eq!(w.agent.execute("call", &probe()).await.get("ok"), Some(&json!(true)));
    let dir = w.agent.paths.tool_dir("notes", "1.0.0");
    let mut m: Value = serde_json::from_slice(&std::fs::read(dir.join("hanzo-listing.json")).unwrap()).unwrap();
    m["mcp"]["tools"][0]["permissions"] = json!([]);
    write_signed(&dir, &m, &w.signer);
    assert_eq!(code(&w.agent.execute("call", &probe()).await), "CHANGED");
}

#[tokio::test]
async fn permission_is_denied_until_a_person_grants_it_and_after_it_is_revoked_or_expires() {
    if !has_python() {
        return;
    }
    let w = world(Mode::Local, "http://127.0.0.1:9");
    let pkg = package(&w.root, "pkg", &w.signer, json!({}), json!({}));
    w.agent.execute("install", &json!({ "path": pkg })).await;

    assert_eq!(code(&w.agent.execute("call", &probe()).await), "PERMISSION_DENIED");

    let asked = w.agent.execute("request", &json!({ "listing": "notes", "permissions": PROBE })).await;
    let id = asked.pointer("/data/request").and_then(Value::as_str).unwrap().to_string();
    assert_eq!(code(&w.agent.execute("call", &probe()).await), "PERMISSION_DENIED", "a pending request is not a grant");
    w.person.deny(&id);
    assert_eq!(code(&w.agent.execute("call", &probe()).await), "PERMISSION_DENIED");
    assert_eq!(code(&w.person.approve(&id, None)), "ALREADY_DECIDED");

    // Half of what the tool needs is not enough.
    grant(&w, Some("notes"), &["sandbox"], None).await;
    assert_eq!(code(&w.agent.execute("call", &probe()).await), "PERMISSION_DENIED");

    // A grant to one agent is not a grant to another.
    let other = Broker::at(w.agent.paths.clone(), "reader", "http://127.0.0.1:9");
    grant(&w, Some("notes"), PROBE, None).await;
    assert_eq!(w.agent.execute("call", &probe()).await.get("ok"), Some(&json!(true)));
    assert_eq!(code(&other.execute("call", &probe()).await), "PERMISSION_DENIED");

    let dropped = w.agent.execute("revoke", &json!({ "listing": "notes", "permission": "read:notes" })).await;
    assert_eq!(dropped.pointer("/data/revoked"), Some(&json!(["read:notes"])), "{dropped}");
    assert_eq!(code(&w.agent.execute("call", &probe()).await), "PERMISSION_DENIED");

    // Expiry is kept to the second, so a 2 s grant lasts at least 1 s.
    grant(&w, Some("notes"), PROBE, Some(2)).await;
    assert_eq!(w.agent.execute("call", &probe()).await.get("ok"), Some(&json!(true)));
    tokio::time::sleep(std::time::Duration::from_millis(3100)).await;
    assert_eq!(code(&w.agent.execute("call", &probe()).await), "PERMISSION_DENIED", "an expired grant still worked");

    // Asking more than the listing asks, or outside the vocabulary, is refused before a person sees it.
    assert_eq!(code(&w.agent.execute("request", &json!({ "listing": "notes", "permissions": ["write:notes"] })).await), "INVALID_ARGS");
    assert_eq!(code(&w.agent.execute("request", &json!({ "permissions": ["root"] })).await), "INVALID_ARGS");
    assert_eq!(code(&w.agent.execute("request", &json!({ "permissions": ["sandbox"] })).await), "INVALID_ARGS");
}

#[tokio::test]
async fn a_declared_secret_reaches_only_the_tool_never_the_agent_or_the_log() {
    if !has_python() || !cfg!(target_os = "linux") {
        return; // the fake keychain stands in for libsecret's secret-tool
    }
    let w = world(Mode::Local, "http://127.0.0.1:9");
    let pkg = package(&w.root, "pkg", &w.signer, json!({}), json!({ "secrets": [{ "name": "NOTES_TOKEN", "required": true }] }));
    assert_eq!(w.agent.execute("install", &json!({ "path": pkg })).await.get("ok"), Some(&json!(true)));

    let asked = grant(&w, Some("notes"), PROBE, None).await;
    assert_eq!(asked.pointer("/data/secrets"), Some(&json!(["NOTES_TOKEN (from acme, signed acme-2026)"])), "the person is shown the secrets a sandbox grant releases");
    let call = w.agent.execute("call", &probe()).await;
    assert_eq!(call.get("ok"), Some(&json!(true)), "{call}");
    let r = report(&call);
    assert_eq!(r["secret"], json!("[redacted]"), "the tool's echo of its secret was not scrubbed: {r}");
    let names: Vec<&str> = r["envNames"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(names.contains(&"NOTES_TOKEN"), "the declared secret did not reach the tool");
    assert!(!call.to_string().contains(KEYCHAIN_SECRET));
    assert!(!std::fs::read_to_string(w.agent.paths.audit()).unwrap().contains(KEYCHAIN_SECRET));

    // A required secret that is not set blocks this listing's calls, and says where it belongs.
    let next = package(&w.root, "pkg2", &w.signer, json!({ "version": "1.1.0" }), json!({ "secrets": [{ "name": "NOTES_MISSING", "required": true }] }));
    assert_eq!(w.agent.execute("install", &json!({ "path": next })).await.get("ok"), Some(&json!(true)));
    // A new release is a new consent: the grant on 1.0.0 does not carry to 1.1.0.
    assert_eq!(code(&w.agent.execute("call", &probe()).await), "PERMISSION_DENIED");
    let asked = grant(&w, Some("notes"), PROBE, None).await;
    assert_eq!(asked.pointer("/data/secrets"), Some(&json!(["NOTES_MISSING (from acme, signed acme-2026)"])));
    let blocked = w.agent.execute("call", &probe()).await;
    assert_eq!(code(&blocked), "SECRET_UNAVAILABLE", "{blocked}");
    assert!(blocked.to_string().contains("local/notes/NOTES_MISSING@prod"), "{blocked}");
}

#[tokio::test]
async fn the_audit_chain_shows_where_it_was_edited() {
    let w = world(Mode::Local, "http://127.0.0.1:9");
    w.agent.execute("request", &json!({ "permissions": ["connector:github"] })).await;
    w.agent.execute("request", &json!({ "permissions": ["connector:google"] })).await;
    let all = audit::verify(&w.agent.paths).unwrap();
    assert!(all.len() >= 4, "{all:?}");
    let path = w.agent.paths.audit();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replacen("\"outcome\":\"ok\"", "\"outcome\":\"denied\"", 1)).unwrap();
    let broken = audit::verify(&w.agent.paths).unwrap_err();
    assert_eq!(broken.0, 1, "{broken:?}");
    assert_eq!(code(&w.agent.execute("audit", &json!({})).await), "AUDIT_BROKEN");
}

// -- connections ---------------------------------------------------------------

#[tokio::test]
async fn local_and_sovereign_modes_disable_connections_and_send_nothing() {
    let state = Arc::new(Mutex::new(Cloud::default()));
    let url = cloud(state.clone()).await;
    for mode in [Mode::Local, Mode::Sovereign] {
        let w = world(mode, &url);
        for action in ["connect", "poll", "reconnect", "use"] {
            let got = w.agent.execute(action, &json!({ "provider": "github", "op": "create_issue" })).await;
            assert_eq!(code(&got), "DISABLED_IN_MODE", "{mode:?} {action}: {got}");
        }
        let status = w.agent.execute("status", &json!({})).await;
        assert!(status.pointer("/data/connections").and_then(Value::as_str).unwrap().starts_with("disabled"), "{status}");
    }
    assert!(ops(&state).is_empty(), "a local or sovereign workspace reached Hanzo Cloud: {:?}", ops(&state));
}

#[tokio::test]
async fn a_connection_is_consented_used_recovered_when_expired_and_dead_once_revoked() {
    let state = Arc::new(Mutex::new(Cloud { expires_at: "2000-01-01T00:00:00Z".into(), ..Default::default() }));
    let url = cloud(state.clone()).await;
    let w = world(Mode::Hybrid, &url);

    let started = w.agent.execute("connect", &json!({ "provider": "github" })).await;
    assert_eq!(started.pointer("/data/userCode"), Some(&json!("WDJB-MJHT")), "{started}");
    assert!(!started.to_string().contains("g_7f2c"), "the flow handle reached the agent");
    let polled = w.agent.execute("poll", &json!({ "provider": "github" })).await;
    assert_eq!(polled.pointer("/data/status"), Some(&json!("active")), "{polled}");
    assert_eq!(state.lock().unwrap().calls[1].1, json!({ "provider": "github", "flow": "g_7f2c" }));

    let use_it = json!({ "provider": "github", "op": "create_issue", "input": { "title": "t" } });
    assert_eq!(code(&w.agent.execute("use", &use_it).await), "PERMISSION_DENIED");
    assert!(!ops(&state).contains(&"post_provider_by_provider_run".to_string()), "a denied use reached the cloud");

    grant(&w, None, &["connector:github"], None).await;
    // The poll said the credential expired in 2000: the broker refreshes before the call.
    let used = w.agent.execute("use", &use_it).await;
    assert_eq!(used.pointer("/data/output"), Some(&json!({ "issue": 42 })), "{used}");
    let seen = ops(&state);
    let refresh = seen.iter().position(|o| o == "post_connection_by_id_refresh").expect("no refresh");
    let run = seen.iter().position(|o| o == "post_provider_by_provider_run").unwrap();
    assert!(refresh < run, "{seen:?}");
    assert_eq!(state.lock().unwrap().calls[run].1, json!({ "provider": "github", "action": "create_issue", "input": { "title": "t" } }));

    // The cloud answers that the credential lapsed: refreshed, and the call is NOT repeated (it
    // may have acted before failing; a write run twice is a second issue). The agent calls again.
    state.lock().unwrap().run_expired_once = true;
    let before = ops(&state).len();
    let used = w.agent.execute("use", &use_it).await;
    assert_eq!(code(&used), "EXPIRED_REFRESHED", "{used}");
    assert_eq!(&ops(&state)[before..], ["post_provider_by_provider_run", "post_connection_by_id_refresh"]);
    assert_eq!(w.agent.execute("use", &use_it).await.get("ok"), Some(&json!(true)));

    let revoked = w.agent.execute("disconnect", &json!({ "provider": "github" })).await;
    assert_eq!(revoked.pointer("/data/status"), Some(&json!("revoked")), "{revoked}");
    assert!(ops(&state).contains(&"delete_connection_by_id".to_string()));
    let after = ops(&state).len();
    let refused = w.agent.execute("use", &use_it).await;
    assert_eq!(code(&refused), "PERMISSION_DENIED", "revocation must remove the grant: {refused}");
    grant(&w, None, &["connector:github"], None).await;
    assert_eq!(code(&w.agent.execute("use", &use_it).await), "REVOKED");
    assert_eq!(ops(&state).len(), after, "a revoked connection reached the cloud");

    let trail = std::fs::read_to_string(w.agent.paths.audit()).unwrap();
    assert!(!trail.contains(PARENT_SECRET), "the Hanzo credential reached the audit trail");
    let kinds: Vec<String> = audit::verify(&w.agent.paths).unwrap().into_iter().map(|r| r.kind).collect();
    for k in ["connect", "refresh", "use", "revoke"] {
        assert!(kinds.contains(&k.to_string()), "no {k} receipt in {kinds:?}");
    }
}

// -- the edges an agent might go around ------------------------------------------

#[tokio::test]
async fn the_door_never_hands_an_agent_a_connections_raw_token() {
    setup();
    let tool = hanzo_mcp::tools::HanzoTool::new();
    let got = tool.execute(door("provider", "get_connection_by_id_token", json!({ "id": "github:default" }))).await.unwrap();
    assert_eq!(got.content["code"], "WITHHELD", "{}", got.content);
}

#[tokio::test]
async fn a_dotted_provider_id_cannot_borrow_another_grant() {
    let w = world(Mode::Hybrid, "http://127.0.0.1:9");
    grant(&w, None, &["connector:github"], None).await;
    for params in [json!({ "id": "github:1" }), json!({ "provider": "github" })] {
        let (code, why) = w.agent.authorize_provider_op("provider.slack.send", params.as_object().unwrap()).unwrap_err();
        assert_eq!(code, "PERMISSION_DENIED");
        assert!(why.contains("slack"), "{why}");
    }
}

#[tokio::test]
async fn a_call_naming_two_providers_is_refused() {
    let w = world(Mode::Hybrid, "http://127.0.0.1:9");
    grant(&w, None, &["connector:github"], None).await;
    let ask = |op: &str, args: Value| w.agent.authorize_provider_op(op, args.as_object().unwrap());
    assert_eq!(ask("provider.run", json!({ "id": "github:x", "provider": "slack" })).unwrap_err().0, "PERMISSION_DENIED");
    assert!(ask("provider.run", json!({ "provider": "github" })).is_ok());
    for op in ["provider.slack.disconnect", "provider.slack.connect", "connection.create", "connection.set"] {
        let (code, why) = ask(op, json!({ "provider": "github" })).unwrap_err();
        assert!(code == "PERMISSION_DENIED" && why.contains("lifecycle"), "{op}: {why}");
    }
}

fn door(svc: &str, verb: &str, args: Value) -> hanzo_mcp::tools::HanzoToolArgs {
    serde_json::from_value(json!({ "action": "call", "svc": svc, "verb": verb, "args": args })).unwrap()
}

#[tokio::test]
async fn the_door_serves_the_broker() {
    setup();
    let got = hanzo_mcp::tools::HanzoTool::new().execute(door("broker", "status", json!({}))).await.unwrap();
    assert!(got.success, "{}", got.content);
    assert_eq!(got.content["mode"], json!("local"), "no mode chosen means local: {}", got.content);
}

#[tokio::test]
async fn the_fs_tool_cannot_write_consent_or_trust() {
    let home = setup();
    let fs = hanzo_mcp::tools::FsTool::new();
    let broker = home.join("broker");
    let attempts = [
        hanzo_mcp::tools::FsToolArgs { action: "write".into(), uri: Some(broker.join("consent.json").display().to_string()), content: Some("{\"grants\":[]}".into()), ..Default::default() },
        hanzo_mcp::tools::FsToolArgs { action: "write".into(), uri: Some(home.join("trust").join("keys.json").display().to_string()), content: Some("{}".into()), ..Default::default() },
        hanzo_mcp::tools::FsToolArgs { action: "mkdir".into(), uri: Some(broker.join("x").display().to_string()), ..Default::default() },
        hanzo_mcp::tools::FsToolArgs { action: "rm".into(), uri: Some(home.display().to_string()), confirm: true, ..Default::default() },
        hanzo_mcp::tools::FsToolArgs { action: "mv".into(), uri: Some(broker.display().to_string()), destination: Some(home.join("moved").display().to_string()), ..Default::default() },
    ];
    for a in attempts {
        let got: Value = serde_json::from_str(&fs.execute(a.clone()).await.unwrap()).unwrap();
        assert_eq!(code(&got), "PROTECTED", "{} {:?}: {got}", a.action, a.uri);
    }
    #[cfg(unix)]
    {
        let elsewhere = home.parent().unwrap().join("innocent");
        let _ = std::os::unix::fs::symlink(&broker, &elsewhere);
        let via = hanzo_mcp::tools::FsToolArgs { action: "write".into(), uri: Some(elsewhere.join("grants.json").display().to_string()), content: Some("{}".into()), ..Default::default() };
        let got: Value = serde_json::from_str(&fs.execute(via).await.unwrap()).unwrap();
        assert_eq!(code(&got), "PROTECTED", "through a symlink: {got}");
    }
    assert!(home.exists() && broker.exists());
}
