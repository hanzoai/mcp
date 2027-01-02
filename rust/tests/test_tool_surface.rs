//! The tool surface a client sees: the canonical 25-tool HIP-0300 surface in one
//! deterministic order every start, and as small as asked with `--tools`.

use hanzo_mcp::{ToolRegistry, CANONICAL_TOOLS, LEGACY_ALIASES};
use serde_json::Value;

fn names(registry: &ToolRegistry) -> Vec<String> {
    registry
        .get_definitions()
        .iter()
        .map(|d| d["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn the_list_has_one_canonical_order_however_many_times_it_is_built() {
    let first = names(&ToolRegistry::with_defaults());
    for _ in 0..20 {
        assert_eq!(first, names(&ToolRegistry::with_defaults()));
    }
    let expected: Vec<String> = CANONICAL_TOOLS.iter().map(|s| (*s).to_string()).collect();
    assert_eq!(first, expected);
    assert_eq!(first.len(), 25);
    assert!(first.contains(&"repl".to_string()));
    assert!(first.contains(&"rsi".to_string()));
    assert!(first.contains(&"zoo".to_string()));
    assert!(first.contains(&"msg".to_string()));
    assert!(first.contains(&"jobs".to_string()));
    for legacy in LEGACY_ALIASES {
        assert!(!first.contains(&legacy.to_string()), "legacy tool {legacy} leaked into tools/list");
    }
}

#[test]
fn restricting_lists_and_serves_only_what_was_named() {
    let mut registry = ToolRegistry::with_defaults();
    registry.restrict(["fs", "code", "shell"]).unwrap();
    assert_eq!(names(&registry), ["fs", "shell", "code"]);
    assert_eq!(registry.list(), ["code", "fs", "shell"]);
}

#[tokio::test]
async fn a_tool_outside_the_list_is_unknown_not_hidden() {
    let mut registry = ToolRegistry::with_defaults();
    registry.restrict(["fs"]).unwrap();
    let denied = registry.execute("exec", serde_json::json!({"action": "help"})).await.unwrap();
    assert!(!denied.success);
    assert_eq!(denied.error.as_deref(), Some("Unknown tool: exec"));
    assert!(registry.execute("fs", serde_json::json!({"action": "help"})).await.unwrap().success);
    // A legacy alias is held to the restricted list too.
    let denied = registry.execute("code_search", serde_json::json!({"query": "x"})).await.unwrap();
    assert_eq!(denied.error.as_deref(), Some("Unknown tool: code_search"));
}

#[test]
fn an_unknown_or_empty_list_is_an_error() {
    let mut registry = ToolRegistry::with_defaults();
    let err = registry.restrict(["fs", "serach"]).unwrap_err().to_string();
    assert!(err.starts_with("unknown tool \"serach\""), "{err}");
    assert!(ToolRegistry::with_defaults().restrict(["", " "]).is_err());
    assert!(ToolRegistry::with_defaults().restrict(Vec::<String>::new()).is_err());
    assert_eq!(registry.list().len(), 25);
}

#[test]
fn the_native_tools_fit_in_four_thousand_tokens() {
    let mut registry = ToolRegistry::with_defaults();
    registry.restrict(["fs", "code", "exec", "kai"]).unwrap();
    let bytes: usize = registry
        .get_definitions()
        .iter()
        .map(|d| serde_json::to_string::<Value>(d).unwrap().len())
        .sum();
    assert!(bytes < 16_000, "{bytes} bytes with kai");
}

/// Little is shown first: a tool's `help` explains every action its schema names.
#[tokio::test]
async fn help_explains_every_action_in_the_schema() {
    let registry = ToolRegistry::with_defaults();
    for tool in ["code", "workspace"] {
        let help = registry.execute(tool, serde_json::json!({ "action": "help" })).await.unwrap().content;
        let tool = registry.get_definitions().into_iter().find(|d| d["name"] == tool).unwrap();
        for action in tool["inputSchema"]["properties"]["action"]["enum"].as_array().unwrap() {
            let action = action.as_str().unwrap();
            assert!(help["data"]["actions"][action].is_string(), "help is silent on {action}: {help}");
        }
    }
}

#[tokio::test]
async fn a_word_that_is_no_action_is_answered_with_the_actions() {
    let registry = ToolRegistry::with_defaults();
    let why = registry.execute("code", serde_json::json!({ "action": "grep" })).await.unwrap_err().to_string();
    assert!(why.starts_with("code: no verb `grep`. Verbs: ") && why.contains("search_symbol"), "{why}");
}

#[tokio::test]
async fn capabilities_lists_the_tools_there_are() {
    let registry = ToolRegistry::with_defaults();
    let said = registry.execute("workspace", serde_json::json!({ "action": "capabilities" })).await.unwrap().content;
    assert_eq!(said["data"]["tools"], serde_json::json!(hanzo_mcp::CANONICAL_TOOLS));
}

/// An action that hands over to another tool works with nothing more than its name.
#[tokio::test]
async fn workspace_actions_work_as_the_schema_shows_them() {
    let registry = ToolRegistry::with_defaults();
    for action in ["config", "system", "mode", "version", "schema"] {
        let said = registry.execute("workspace", serde_json::json!({ "action": action })).await.unwrap().content;
        assert_eq!(said["ok"], true, "{action}: {said}");
    }
}

#[tokio::test]
async fn code_jq_reads_the_text_its_schema_names() {
    let registry = ToolRegistry::with_defaults();
    let said = registry
        .execute("code", serde_json::json!({ "action": "jq", "filter": ".a", "text": r#"{"a":7}"# }))
        .await
        .unwrap();
    assert!(said.success, "{:?}", said.error);
    assert!(said.content.to_string().contains('7'), "{}", said.content);
}
