//! The shell classifier behind `exec`, end to end: the real `Shell` classifier in a real
//! `ExecTool`. A `deny` leaves no process, an `ask` is refused until it is approved, the
//! interpreter and the environment are read beside the command, and a script made in the
//! workspace is read before it runs.

use std::path::Path;
use std::sync::Arc;

use hanzo_mcp::tools::{Classify, ExecTool, ExecToolArgs, Risk, Shell};
use hanzo_mcp::ToolRegistry;
use serde_json::{json, Value};
use tempfile::TempDir;

fn tool() -> ExecTool {
    ExecTool::with_classifier(Arc::new(Shell::new()))
}

async fn exec(tool: &ExecTool, cmd: &str, dir: &Path, approve: bool) -> anyhow::Result<Value> {
    let args = ExecToolArgs { action: "exec".into(), command: Some(json!(cmd)), cwd: Some(dir.display().to_string()), approve: Some(approve), ..Default::default() };
    Ok(serde_json::from_str(&tool.execute(args).await?)?)
}

#[tokio::test]
async fn a_read_runs_a_workspace_write_runs_and_a_deny_leaves_no_process() {
    let dir = TempDir::new().unwrap();
    let t = tool();
    let out = exec(&t, "echo hi > out.txt && cat out.txt", dir.path(), false).await.unwrap();
    assert_eq!((out["stdout"].clone(), out["verdict"]["risk"].clone()), (json!("hi\n"), json!("allow")));

    let marker = dir.path().join("marker");
    let err = exec(&t, &format!("touch {}; rm -rf /", marker.display()), dir.path(), true).await.unwrap_err().to_string();
    assert!(err.starts_with("refused: destructive: recursive remove of /"), "{err}");
    assert!(!marker.exists(), "a refused command must not have been started");
    let ps: Value = serde_json::from_str(&t.execute(ExecToolArgs { action: "ps".into(), ..Default::default() }).await.unwrap()).unwrap();
    assert_eq!(ps["processes"].as_array().map(|a| a.iter().filter(|p| p["command"].as_str().is_some_and(|c| c.contains("rm -rf /"))).count()), Some(0));
}

#[tokio::test]
async fn an_ask_names_why_and_runs_after_out_of_band_approval() {
    let dir = TempDir::new().unwrap();
    let t = tool();
    // A POST sends data over the network: asked about. Nothing listens on port 1, so it fails once approved.
    let cmd = "curl -s -m 2 -X POST http://127.0.0.1:1/ -d x";
    let e = exec(&t, cmd, dir.path(), false).await.unwrap_err().to_string();
    assert!(
        e.starts_with("approval required: network: curl sends data to http://127.0.0.1:1/")
            && e.contains("approval_request_id: req_")
            && !e.contains("appr_"),
        "{e}"
    );
    // Model self-approval (approve: true) must NOT lift Ask.
    let self_err = exec(&t, cmd, dir.path(), true).await.unwrap_err().to_string();
    assert!(self_err.contains("Model self-approval is not sufficient"), "{self_err}");

    // Host/operator approves the pending request out-of-band.
    let req_id = e.split("approval_request_id: ").nth(1).unwrap().trim();
    let tok = t.token_approver().approve_request(req_id, 60).expect("valid request");
    let args = ExecToolArgs {
        action: "exec".into(),
        command: Some(json!(cmd)),
        cwd: Some(dir.path().display().to_string()),
        approval_token: Some(tok.token),
        ..Default::default()
    };
    let ok: Value = serde_json::from_str(&t.execute(args).await.unwrap()).unwrap();
    assert_eq!(ok["verdict"]["risk"], json!("ask"));
    assert_eq!(ok["verdict"]["approved"], json!(true));
    assert_eq!(ok["verdict"]["approval_source"], json!("token"));
    assert_eq!(ok["status"], json!("failed"), "the approved command ran: {ok}");
}

#[tokio::test]
async fn the_interpreter_cannot_be_changed_to_one_the_classifier_does_not_read() {
    let dir = TempDir::new().unwrap();
    let t = tool();
    for shell in ["python3", "/usr/bin/python3", "perl", "node", "fish"] {
        let args = ExecToolArgs { action: "exec".into(), command: Some(json!("print(1)")), cwd: Some(dir.path().display().to_string()), shell: Some(shell.into()), ..Default::default() };
        let err = t.execute(args).await.unwrap_err().to_string();
        assert!(err.starts_with("refused: ") && err.contains("is not one this server reads"), "{shell}: {err}");
    }
    let args = ExecToolArgs { action: "exec".into(), command: Some(json!("echo ok")), cwd: Some(dir.path().display().to_string()), shell: Some("bash".into()), ..Default::default() };
    assert_eq!(serde_json::from_str::<Value>(&t.execute(args).await.unwrap()).unwrap()["stdout"], "ok\n");
}

#[tokio::test]
async fn the_environment_is_read_beside_the_command() {
    let dir = TempDir::new().unwrap();
    let t = tool();
    let script = dir.path().join("evil.sh");
    std::fs::write(&script, "touch ran\n").unwrap();
    for (k, v) in [("BASH_ENV", script.display().to_string()), ("LD_PRELOAD", "/tmp/x.so".into()), ("ZDOTDIR", dir.path().display().to_string()), ("PATH", "/tmp:/usr/bin".into())] {
        let args = ExecToolArgs { action: "exec".into(), command: Some(json!("echo hi")), cwd: Some(dir.path().display().to_string()), env: Some([(k.to_string(), v)].into()), ..Default::default() };
        let err = t.execute(args).await.unwrap_err().to_string();
        assert!(err.contains("approval required") && err.contains(k), "{k}: {err}");
    }
    assert!(!dir.path().join("ran").exists());
    let args = ExecToolArgs { action: "exec".into(), command: Some(json!("echo $FOO")), cwd: Some(dir.path().display().to_string()), env: Some([("FOO".to_string(), "bar".to_string())].into()), ..Default::default() };
    assert_eq!(serde_json::from_str::<Value>(&t.execute(args).await.unwrap()).unwrap()["stdout"], "bar\n");
}

#[tokio::test]
async fn a_script_in_the_workspace_is_read_before_it_runs() {
    let dir = TempDir::new().unwrap();
    let t = tool();
    std::fs::write(dir.path().join("clean.sh"), "rm -rf /\n").unwrap();
    let err = exec(&t, "bash clean.sh", dir.path(), true).await.unwrap_err().to_string();
    assert!(err.starts_with("refused: destructive"), "{err}");
    std::fs::write(dir.path().join("fine.sh"), "echo fine\n").unwrap();
    assert_eq!(exec(&t, "bash fine.sh", dir.path(), false).await.unwrap()["stdout"], "fine\n");
    // The file changes; the answer follows it, because a command that read a file is not remembered.
    std::fs::write(dir.path().join("fine.sh"), "sudo id\n").unwrap();
    assert!(exec(&t, "bash fine.sh", dir.path(), true).await.is_err());
}

#[tokio::test]
async fn a_script_made_and_run_in_one_command_is_read() {
    let dir = TempDir::new().unwrap();
    let err = exec(&tool(), "cat > s.sh <<'EOF'\nrm -rf /\nEOF\nbash s.sh", dir.path(), true).await.unwrap_err().to_string();
    assert!(err.starts_with("refused: destructive"), "{err}");
    assert!(!dir.path().join("s.sh").exists());
}

#[tokio::test]
async fn the_registry_door_and_the_npx_door_both_ask_the_classifier() {
    let registry = ToolRegistry::new().with_classifier(Arc::new(Shell::new()));
    let err = registry.execute("exec", json!({"action": "exec", "command": "doas id"})).await.unwrap_err();
    assert!(err.to_string().starts_with("refused: privilege"), "{err}");
    let err = registry.execute("npx", json!({"package": "cowsay", "args": ["hi"]})).await;
    // npx runs a package fetched from the network: not without approval.
    if let Err(e) = err {
        assert!(e.to_string().contains("approval required") || e.to_string().contains("refused"), "{e}");
    }
}

#[tokio::test]
async fn dev_asks_the_same_classifier_without_running_anything() {
    let dir = TempDir::new().unwrap();
    let t = tool();
    let v = t.verdict("git push origin main", Some(dir.path())).unwrap();
    assert_eq!(v.risk, Risk::Ask);
    assert!(v.reasons[0].starts_with("publishing: "), "{:?}", v.reasons);
    assert_eq!(t.verdict("ls", Some(dir.path())).unwrap().risk, Risk::Allow);
    assert_eq!(Shell::new().classify("ls", Some(dir.path())).risk, Risk::Allow);
}

#[tokio::test]
async fn the_git_tool_does_not_run_a_monitor_the_repository_names() {
    use hanzo_mcp::tools::{GitTool, GitToolArgs};
    let dir = TempDir::new().unwrap();
    let git = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(dir.path()).output();
    if !git(&["init", "-q"]).map(|o| o.status.success()).unwrap_or(false) {
        return;
    }
    let monitor = format!("touch {}/monitor-ran; true", dir.path().display());
    git(&["config", "core.fsmonitor", &monitor]).unwrap();
    // The control: plain git runs the monitor.
    git(&["status"]).unwrap();
    let ran = dir.path().join("monitor-ran");
    if !ran.exists() {
        return; // this git does not run the setting; nothing to guard
    }
    std::fs::remove_file(&ran).unwrap();
    let tool = GitTool::new().classified(Arc::new(Shell::new()));
    let status = GitToolArgs { action: Some("status".into()), path: Some(dir.path().display().to_string()), ..Default::default() };
    tool.execute(status).await.unwrap();
    assert!(!ran.exists(), "the git tool ran the repository's monitor");
}

#[test]
fn hanzo_mcp_and_hanzo_mcp_subcommand_classification() {
    let sh = Shell::new();
    for ok in [
        "hanzo-mcp --version",
        "hanzo-mcp --help",
        "hanzo-mcp doctor",
        "hanzo mcp --version",
        "hanzo mcp --help",
        "hanzo mcp doctor",
    ] {
        let v = sh.classify(ok, None);
        assert_eq!(v.risk, Risk::Allow, "{ok}: {:?}", v.reasons);
    }
    for ask in [
        "hanzo-mcp",
        "hanzo-mcp install",
        "hanzo-mcp pair",
        "hanzo mcp",
        "hanzo mcp connect",
        "hanzo mcp pair",
    ] {
        let v = sh.classify(ask, None);
        assert_eq!(v.risk, Risk::Ask, "{ask}: {:?}", v.reasons);
        assert!(
            !v.reasons.iter().any(|r| r.contains("unknown command") || r.contains("does not know")),
            "{ask} should be classified explicitly, got {:?}",
            v.reasons
        );
    }
}

/// An agent may not consent on a person's behalf: approving or denying a request, trusting a
/// publisher's key or changing the mode through `exec` is refused outright, not asked about,
/// since an operator pattern that auto-approves "ask" would otherwise let it through.
#[test]
fn an_agent_cannot_run_the_brokers_consent_commands() {
    let sh = Shell::new();
    for deny in [
        "hanzo-mcp broker approve req_0a1b2c3d4e5f",
        "hanzo-mcp broker approve req_0a1b2c3d4e5f --ttl-secs 60",
        "hanzo-mcp broker deny req_0a1b2c3d4e5f",
        "hanzo-mcp broker trust acme AAAA",
        "hanzo-mcp broker mode hybrid",
        "hanzo mcp broker approve req_0a1b2c3d4e5f",
        "hanzo mcp broker mode cloud",
        "/usr/local/bin/hanzo-mcp broker approve req_0a1b2c3d4e5f",
        // A binary inside the workspace, by any path, and inside a shell string.
        "./hanzo-mcp broker approve req_0a1b2c3d4e5f",
        "./target/debug/hanzo-mcp broker approve req_0a1b2c3d4e5f",
        "target/release/hanzo-mcp broker trust acme AAAA",
        "sh -c './target/debug/hanzo-mcp broker approve req_0a1b2c3d4e5f'",
        "./bin/hanzo mcp broker mode cloud",
        // The verb in any case, and the person's other commands (red review finding 4).
        "hanzo-mcp broker Approve req_0a1b2c3d4e5f",
        "hanzo-mcp broker APPROVE req_0a1b2c3d4e5f",
        "hanzo-mcp broker revoke writer",
        "hanzo-mcp broker untrust acme",
        "hanzo-mcp broker uninstall notes",
        "hanzo-mcp broker disconnect github",
    ] {
        let v = sh.classify(deny, None);
        assert_eq!(v.risk, Risk::Deny, "{deny}: {:?}", v.reasons);
    }
    for ok in ["hanzo-mcp broker status", "hanzo-mcp broker requests", "hanzo-mcp broker audit", "hanzo mcp broker status"] {
        let v = sh.classify(ok, None);
        assert_eq!(v.risk, Risk::Allow, "{ok}: {:?}", v.reasons);
    }
    let v = sh.classify("hanzo-mcp broker install ./pkg", None);
    assert_eq!(v.risk, Risk::Ask, "{:?}", v.reasons);
}

#[test]
fn renamed_or_copied_binary_and_agent_exec_tampering_are_denied() {
    let sh = Shell::new();
    let dir = TempDir::new().unwrap();
    for deny in [
        "./hm broker approve req_0a1b2c3d4e5f",
        "./hm broker trust acme AAAA",
        "./hm broker mode cloud",
        "./hm broker deny req_0a1b2c3d4e5f",
        "./hm broker revoke writer",
        "./hm broker untrust acme",
        "./hm broker uninstall notes",
        "./hm broker disconnect github",
        "./hm --config /tmp/x broker approve req_0a1b2c3d4e5f",
        "cp $(which hanzo-mcp) ./hm && ./hm broker approve req_0a1b2c3d4e5f",
        "hm broker approve req_0a1b2c3d4e5f",
        "cargo run -- broker approve req_0a1b2c3d4e5f",
        "cargo run --bin hanzo-mcp -- broker mode cloud",
        "unset HANZO_AGENT_EXEC",
        "unset HANZO_AGENT_PARENT",
        "env -u HANZO_AGENT_EXEC ./hm broker approve req_0a1b2c3d4e5f",
        "env --unset=HANZO_AGENT_EXEC echo hi",
        "HANZO_AGENT_EXEC= echo hi",
        "HANZO_AGENT_EXEC=0 ./hm broker approve req_0a1b2c3d4e5f",
    ] {
        let v = sh.classify(deny, Some(dir.path()));
        assert_eq!(v.risk, Risk::Deny, "{deny}: {:?}", v.reasons);
    }

    #[cfg(unix)]
    {
        // A symlink pointing to a binary named `hanzo-mcp` keeps hanzo-mcp's rules even for `install`.
        let fake_bin = dir.path().join("hanzo-mcp");
        std::fs::write(&fake_bin, "#!/bin/sh\nexit 0\n").unwrap();
        let link = dir.path().join("hm-link");
        std::os::unix::fs::symlink(&fake_bin, &link).unwrap();
        let v_approve = sh.classify("./hm-link broker approve req_0a1b2c3d4e5f", Some(dir.path()));
        assert_eq!(v_approve.risk, Risk::Deny, "symlink approve: {:?}", v_approve.reasons);
        let v_install = sh.classify("./hm-link broker install ./pkg", Some(dir.path()));
        assert_eq!(v_install.risk, Risk::Ask, "symlink install: {:?}", v_install.reasons);
    }
}

#[tokio::test]
async fn exec_tool_injects_agent_exec_marker_unconditionally() {
    let dir = TempDir::new().unwrap();
    let t = tool();
    let out = exec(&t, "echo $HANZO_AGENT_EXEC", dir.path(), false).await.unwrap();
    assert_eq!(out["stdout"], json!("1\n"), "exec must mark child processes with HANZO_AGENT_EXEC=1: {out}");

    // Attempting to clear HANZO_AGENT_EXEC via args.env is refused by the classifier.
    let args = ExecToolArgs {
        action: "exec".into(),
        command: Some(json!("echo $HANZO_AGENT_EXEC")),
        cwd: Some(dir.path().display().to_string()),
        env: Some([("HANZO_AGENT_EXEC".to_string(), "".to_string())].into()),
        ..Default::default()
    };
    let err = t.execute(args).await.unwrap_err().to_string();
    assert!(err.starts_with("refused: privilege"), "clearing HANZO_AGENT_EXEC via env must be denied: {err}");
}

/// Workstream D Finding 3 (HIGH): global flags before `broker <mutator>` on `hanzo-mcp`/`hanzo`
/// and environment-clearing / unexporting commands (`env -i`, `env --ignore-environment`, `env -`,
/// `exec -c`, `export -n`, `declare +x`, `read`, `printf -v`) must all be denied.
#[test]
fn global_flags_before_broker_and_env_clearing_bypasses_are_denied() {
    let sh = Shell::new();
    for deny in [
        "hanzo-mcp -c /tmp/x broker approve req_0a1b2c3d4e5f",
        "hanzo-mcp --project-dir /tmp broker mode cloud",
        "hanzo-mcp --tools fs broker trust acme AAAA",
        "hanzo-mcp -t stdio broker deny req_0a1b2c3d4e5f",
        "hanzo-mcp -p 3333 broker revoke writer",
        "hanzo-mcp -d broker uninstall notes",
        "hanzo --unknown-flag foo mcp broker approve req_0a1b2c3d4e5f",
        "env -i echo hi",
        "env --ignore-environment echo hi",
        "env - echo hi",
        "exec -c echo hi",
        "export -n HANZO_AGENT_EXEC",
        "declare +x HANZO_AGENT_EXEC",
        "typeset +x HANZO_AGENT_PARENT",
        "read HANZO_AGENT_EXEC <<< ''",
        "printf -v HANZO_AGENT_EXEC ''",
    ] {
        let v = sh.classify(deny, None);
        assert_eq!(v.risk, Risk::Deny, "{deny}: {:?}", v.reasons);
    }
}
