//! Integration checks for the installed launcher and the one-request client.
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn invoke(args: &[&str], body: &str) -> Output {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_hanzo-mcp"))
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("APPDATA", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(body.as_bytes());
    child.wait_with_output().unwrap()
}

#[test]
fn a_call_is_a_single_mcp_result_and_respects_server_filters() {
    let out = invoke(
        &["--tools", "research", "call", "exec"],
        r#"{"action":"list"}"#,
    );
    assert!(!out.status.success());
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["isError"], true);
    assert!(r["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Unknown tool"));
    let out = invoke(&["call", "exec"], r#"{"action":"list"}"#);
    assert!(out.status.success(), "{:?}", out.stderr);
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["isError"], false);
    assert!(r["content"][0]["text"].is_string());
}

#[test]
fn rejects_invalid_input_and_unattended_sudo() {
    for invalid in ["[]", "{", "{}{}", "null"] {
        let out = invoke(&["call", "research"], invalid);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
    let out = invoke(&["--sudo", "call", "exec"], "{}");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("person at the client"));
}

#[test]
fn stdio_alias_lists_what_the_registered_transport_lists() {
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"codex","version":"test"}
    }});
    let ready = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    let list = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
    let body = format!("{init}\n{ready}\n{list}\n");
    let mut schemas = vec![];
    for args in [&["stdio"][..], &["--transport", "stdio"][..]] {
        let out = invoke(args, &body);
        assert!(out.status.success(), "{:?}", out.stderr);
        let messages: Vec<Value> = String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let tools = messages.iter().find(|v| v["id"] == 2).unwrap()["result"]["tools"]
            .as_array()
            .unwrap();
        assert!(tools.iter().any(|v| v["name"] == "research"));
        schemas.push(tools.clone());
    }
    assert_eq!(schemas[0], schemas[1]);
}
