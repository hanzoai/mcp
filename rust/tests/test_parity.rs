//! This server's tool list, actions and parameters are the ones `schema/tools.json` defines,
//! save where it says they differ.

use hanzo_mcp::ToolRegistry;
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn sorted(values: impl IntoIterator<Item = String>) -> BTreeSet<String> {
    values.into_iter().collect()
}

fn strings(v: &Value) -> BTreeSet<String> {
    sorted(v.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)))
}

#[test]
fn the_surface_is_the_one_defined() {
    let schema: Value = serde_json::from_str(include_str!("../../schema/tools.json")).unwrap();
    let absent = strings(&schema["absent"]["rust"]);
    let expected: Vec<&str> = schema["order"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .filter(|n| !absent.contains(*n))
        .collect();

    let definitions = ToolRegistry::with_defaults().get_definitions();
    let listed: Vec<&str> = definitions.iter().filter_map(|d| d["name"].as_str()).collect();
    assert_eq!(listed, expected);

    let mut wrong = Vec::new();
    for d in &definitions {
        let name = d["name"].as_str().unwrap();
        let want = schema["differs"]["rust"].get(name).unwrap_or(&schema["tools"][name]);
        let properties = d["inputSchema"]["properties"].as_object().cloned().unwrap_or_default();
        let actions = strings(properties.get("action").map_or(&Value::Null, |a| &a["enum"]));
        let params = sorted(properties.keys().filter(|k| *k != "action").cloned());
        if actions != strings(&want["actions"]) || params != strings(&want["params"]) {
            wrong.push(format!("\"{name}\": {}", json!({ "actions": actions, "params": params })));
        }
    }
    assert!(wrong.is_empty(), "schema/tools.json differs from this server; it has:\n{}", wrong.join(",\n"));
}

/// `who`, `msg` and `job` are listed with exactly the schemas that define them: types, required
/// and descriptions.
#[test]
fn who_msg_and_job_are_listed_as_defined() {
    let definitions = ToolRegistry::with_defaults().get_definitions();
    for (name, built, text) in [
        ("who", include_str!("../schema/who.json"), include_str!("../../schema/who.json")),
        ("msg", include_str!("../schema/msg.json"), include_str!("../../schema/msg.json")),
        ("job", include_str!("../schema/job.json"), include_str!("../../schema/job.json")),
    ] {
        assert_eq!(built, text);
        let schema: Value = serde_json::from_str(text).unwrap();
        let listed = definitions.iter().find(|d| d["name"] == name).unwrap();
        assert_eq!(listed["description"], schema["description"]);
        assert_eq!(listed["inputSchema"], schema["inputSchema"]);
    }
}
