use super::*;

#[test]
fn canonical_tools_are_advertised_with_zero_legacy_leakage() {
    let registry = ToolRegistry::with_defaults();
    let defs = registry.get_definitions();
    let names: Vec<&str> = defs.iter().filter_map(|d| d["name"].as_str()).collect();
    assert_eq!(names.as_slice(), CANONICAL_TOOLS);
    assert_eq!(defs.len(), 25);
    assert!(names.contains(&"zoo"));
    assert!(names.contains(&"msg"));
    assert!(names.contains(&"jobs"));

    // Zero fragmented tools in tools/list
    for legacy in LEGACY_ALIASES {
        assert!(!names.contains(legacy), "legacy alias {legacy} must not appear in tools/list");
    }
}

#[tokio::test]
async fn think_delegates_agent_sub_actions_to_agent_tool() {
    let registry = ToolRegistry::with_defaults();
    let res = registry
        .execute("think", json!({ "action": "agent", "sub_action": "list" }))
        .await
        .unwrap();
    assert_eq!(res.content["ok"], true, "{}", res.content);
    assert_eq!(res.content["meta"]["tool"], "agent");
    assert!(res.content["data"]["native"].as_array().unwrap().iter().any(|a| a["name"] == "muse"));

    let missing = registry
        .execute("think", json!({ "action": "agent", "agent": "muse" }))
        .await
        .unwrap();
    assert_eq!(missing.content["meta"]["tool"], "agent");
    assert_eq!(missing.content["meta"]["action"], "run");
    assert_eq!(missing.content["error"]["code"], "INVALID_ARGS");
}

#[test]
fn read_only_tools_say_so_and_the_rest_do_not() {
    let defs = ToolRegistry::with_defaults().get_definitions();
    for t in READ_ONLY {
        let d = defs.iter().find(|d| d["name"] == *t).unwrap_or_else(|| panic!("{t} is not listed"));
        assert_eq!(d["annotations"]["readOnlyHint"], true, "{t}");
    }
    for t in ["shell", "repl", "fs", "git", "kai", "skills", "tracker", "coding", "zoo", "msg", "jobs", "hanzo", "memory"] {
        let d = defs.iter().find(|d| d["name"] == t).unwrap_or_else(|| panic!("{t} is not listed"));
        assert_ne!(d["annotations"]["readOnlyHint"], true, "{t} must not claim to be read-only");
    }
    // A tool with no hints carries no annotations key at all.
    let kai = defs.iter().find(|d| d["name"] == "kai").unwrap();
    assert!(kai.get("annotations").is_none(), "kai: {:?}", kai.get("annotations"));
    let mut legacy = ToolRegistry::with_defaults();
    legacy.restrict(["code_index"]).unwrap();
    let ci = legacy.get_definitions().into_iter().find(|d| d["name"] == "code_index").unwrap();
    assert!(ci.get("annotations").is_none(), "code_index: {:?}", ci.get("annotations"));
}

#[test]
fn annotations_are_an_object_or_absent_never_null() {
    // The MCP SDK rejects the whole tools/list over one `"annotations": null`.
    for d in ToolRegistry::with_defaults().get_definitions() {
        if let Some(a) = d.get("annotations") {
            assert!(a.is_object(), "{}: annotations is {a}", d["name"]);
        }
    }
}

#[test]
fn every_built_in_tool_is_titled_and_hinted() {
    let defs = ToolRegistry::with_defaults().get_definitions();
    let builtins = ["shell", "repl", "fs", "code", "git", "fetch", "workspace", "plan", "think", "memory",
        "computer", "browser", "tasks", "hanzo"];
    for t in builtins {
        let d = defs.iter().find(|d| d["name"] == t).unwrap_or_else(|| panic!("{t} is not listed"));
        let a = &d["annotations"];
        assert!(a["title"].is_string(), "{t} has no title");
        assert!(a["readOnlyHint"].is_boolean(), "{t} has no readOnlyHint");
        if a["readOnlyHint"] == false {
            assert!(a["destructiveHint"].is_boolean(), "{t} has no destructiveHint");
        }
    }
    // Anything that can write or delete files, or run commands, must say it is destructive.
    for t in ["shell", "repl", "fs", "code", "git", "memory"] {
        let d = defs.iter().find(|d| d["name"] == t).unwrap();
        assert_eq!(d["annotations"]["destructiveHint"], true, "{t}");
    }
    // Legacy runner aliases also carry destructive hints when explicitly restricted in.
    let mut runners = ToolRegistry::with_defaults();
    runners.restrict(["npx", "uvx"]).unwrap();
    for t in ["npx", "uvx"] {
        let d = runners.get_definitions().into_iter().find(|d| d["name"] == t).unwrap();
        assert_eq!(d["annotations"]["destructiveHint"], true, "{t}");
        assert!(d["annotations"]["title"].is_string(), "{t} has no title");
    }
}

#[tokio::test]
async fn legacy_aliases_execute_silently_on_tools_call() {
    let registry = ToolRegistry::with_defaults();
    let guard = registry
        .execute("kai_command_guard", json!({ "command": "cargo test" }))
        .await
        .unwrap();
    assert_eq!(guard.content["ok"], true);
    assert_eq!(guard.content["data"]["verdict"], "allow");

    let unified_guard = registry
        .execute("kai", json!({ "action": "command_guard", "command": "cargo test" }))
        .await
        .unwrap();
    assert_eq!(unified_guard.content["data"]["verdict"], "allow");
}

#[tokio::test]
async fn test_proc_execute() {
    let registry = ToolRegistry::new();
    assert!(registry.execute("shell", json!({ "action": "help" })).await.is_ok());
    assert!(registry.execute("exec", json!({ "action": "help" })).await.is_ok());
}

#[tokio::test]
async fn test_fs_execute() {
    let registry = ToolRegistry::new();
    let result = registry.execute("fs", json!({ "action": "help" })).await;
    assert!(result.is_ok());
}

#[test]
fn test_version() {
    let v = version();
    assert_eq!(v["tools"], 25);
}

#[test]
fn tools_list_json_cache_matches_definitions_and_invalidates_on_restrict() {
    let mut registry = ToolRegistry::with_defaults();
    let full_defs = registry.get_definitions();
    let full_json: Value = serde_json::from_str(&registry.tools_list_json()).unwrap();
    assert_eq!(full_json["tools"], Value::Array(full_defs));

    registry.restrict(["fs", "shell"]).unwrap();
    let restricted_defs = registry.get_definitions();
    let restricted_json: Value = serde_json::from_str(&registry.tools_list_json()).unwrap();
    assert_eq!(restricted_defs.len(), 2);
    assert_eq!(restricted_json["tools"], Value::Array(restricted_defs));
}
