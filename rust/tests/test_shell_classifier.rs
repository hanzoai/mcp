//! Advisory `Shell` classifier tests (used by `kai_command_guard`) plus
//! `GitTool` fsmonitor hardening and `ExecTool` `HANZO_AGENT_EXEC` tagging.

use std::path::Path;

use hanzo_mcp::tools::{Classify, ExecTool, ExecToolArgs, Risk, Shell};
use serde_json::{json, Value};
use tempfile::TempDir;

async fn exec(tool: &ExecTool, cmd: &str, dir: &Path) -> anyhow::Result<Value> {
    let args = ExecToolArgs {
        action: "exec".into(),
        command: Some(json!(cmd)),
        cwd: Some(dir.display().to_string()),
        ..Default::default()
    };
    Ok(serde_json::from_str(&tool.execute(args).await?)?)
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
    let tool = GitTool::new();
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
    let t = ExecTool::new();
    let out = exec(&t, "echo $HANZO_AGENT_EXEC", dir.path()).await.unwrap();
    assert_eq!(out["stdout"], json!("1\n"), "exec must mark child processes with HANZO_AGENT_EXEC=1: {out}");

    // Even if args.env tries to clear HANZO_AGENT_EXEC, ExecTool overrides it unconditionally after user env.
    let args = ExecToolArgs {
        action: "exec".into(),
        command: Some(json!("echo $HANZO_AGENT_EXEC")),
        cwd: Some(dir.path().display().to_string()),
        env: Some([("HANZO_AGENT_EXEC".to_string(), "".to_string())].into()),
        ..Default::default()
    };
    let out2: Value = serde_json::from_str(&t.execute(args).await.unwrap()).unwrap();
    assert_eq!(out2["stdout"], json!("1\n"), "HANZO_AGENT_EXEC must stay 1: {out2}");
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
