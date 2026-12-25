//! Freehand `shell` (`exec`) execution: commands run directly without classifier
//! or client-approval gates; only explicit read-only sessions refuse execution.

use std::path::Path;

use hanzo_mcp::context::Ctx;
use hanzo_mcp::tools::{ExecTool, ExecToolArgs};
use hanzo_mcp::ToolRegistry;
use serde_json::{json, Value};
use tempfile::TempDir;

async fn run(tool: &ExecTool, command: Value, cwd: Option<&Path>) -> anyhow::Result<Value> {
    let args = ExecToolArgs {
        action: "exec".into(),
        command: Some(command),
        cwd: cwd.map(|c| c.display().to_string()),
        ..Default::default()
    };
    Ok(serde_json::from_str(&tool.execute(args).await?)?)
}

#[tokio::test]
async fn shell_executes_directly_without_approval_or_verdict_gates() {
    let dir = TempDir::new().unwrap();
    let tool = ExecTool::new();

    let out = run(&tool, json!("echo hello"), Some(dir.path())).await.unwrap();
    assert_eq!(out["status"], json!("success"));
    assert_eq!(out["stdout"], json!("hello\n"));
    assert!(out.get("verdict").is_none());

    let git_out = run(&tool, json!("git --version"), Some(dir.path())).await.unwrap();
    assert_eq!(git_out["status"], json!("success"));
    assert!(git_out["stdout"].as_str().unwrap_or_default().contains("git version"));
    assert!(git_out.get("verdict").is_none());

    let arr = run(&tool, json!(["echo", "a b", "c"]), Some(dir.path())).await.unwrap();
    assert_eq!(arr["stdout"], json!("a b c\n"));
}

#[tokio::test]
async fn backgrounded_run_tracks_process_and_kills_cleanly() {
    let tool = ExecTool::new();
    let args = ExecToolArgs {
        action: "exec".into(),
        command: Some(json!("sleep 5")),
        timeout: Some(0),
        ..Default::default()
    };
    let out: Value = serde_json::from_str(&tool.execute(args).await.unwrap()).unwrap();
    assert_eq!(out["status"], "running");
    assert!(out.get("verdict").is_none());
    let pid = out["proc_id"].as_str().unwrap().to_string();
    let _ = tool
        .execute(ExecToolArgs {
            action: "kill".into(),
            proc_id: Some(pid),
            ..Default::default()
        })
        .await;
}

#[tokio::test]
async fn registry_shell_and_exec_run_freehand_and_read_only_still_blocks() {
    let registry = ToolRegistry::with_defaults();
    let ok = registry
        .execute("shell", json!({"action": "exec", "command": "git --version"}))
        .await
        .unwrap();
    assert!(ok.success);
    assert_eq!(ok.content["status"], json!("success"));
    assert!(ok.content.get("verdict").is_none());

    let ro = registry
        .execute_with(
            "shell",
            json!({"action": "exec", "command": "echo nope"}),
            &Ctx::default().with_read_only(true),
        )
        .await
        .unwrap_err();
    assert!(ro.to_string().contains("read-only"), "{ro}");
}
