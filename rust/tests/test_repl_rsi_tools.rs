//! Integration tests for canonical `repl` and `rsi` tools registered in `ToolRegistry`.

use hanzo_mcp::{ToolRegistry, CANONICAL_TOOLS};
use serde_json::{json, Value};

#[test]
fn repl_and_rsi_are_advertised_with_strict_schemas() {
    let registry = ToolRegistry::with_defaults();
    let defs = registry.get_definitions();
    assert_eq!(CANONICAL_TOOLS.len(), 21);
    assert_eq!(defs.len(), 21);

    let repl = defs
        .iter()
        .find(|d| d["name"] == "repl")
        .expect("repl is advertised");
    let langs: Vec<&str> = repl["inputSchema"]["properties"]["lang"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(langs, ["py", "ts", "js", "rs", "go", "cpp", "sh"]);
    assert_eq!(repl["inputSchema"]["properties"]["lang"]["default"], "py");
    assert_eq!(repl["inputSchema"]["additionalProperties"], false);

    let rsi = defs
        .iter()
        .find(|d| d["name"] == "rsi")
        .expect("rsi is advertised");
    assert!(rsi["description"]
        .as_str()
        .unwrap()
        .contains("HIP-0369 §14"));
    let primitives: Vec<&str> = rsi["inputSchema"]["properties"]["action"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        primitives,
        ["corpus", "probe", "edit", "quant", "memory", "harness", "eval"]
    );
}

#[tokio::test]
async fn repl_executes_py_default_persists_state_resets_and_rejects_p() {
    let registry = ToolRegistry::with_defaults();

    // Rejects "p" and unknown language identifiers without spawning.
    let bad = registry
        .execute("repl", json!({ "lang": "p", "code": "1 + 1" }))
        .await
        .unwrap();
    assert_eq!(bad.content["ok"], false, "{}", bad.content);
    assert_eq!(bad.content["error"]["code"], "INVALID_ARGS");
    assert!(bad.content["error"]["message"]
        .as_str()
        .unwrap()
        .contains("invalid repl lang 'p'"));

    // Defaults to Python and persists bindings across turns.
    let r1 = registry
        .execute("repl", json!({ "code": "x = 21\nx * 2" }))
        .await
        .unwrap();
    assert_eq!(r1.content["ok"], true, "{}", r1.content);
    assert_eq!(r1.content["data"]["lang"], "py");
    assert_eq!(r1.content["data"]["exit_code"], 0);
    assert_eq!(r1.content["data"]["stdout"].as_str().unwrap().trim(), "42");

    let r2 = registry
        .execute("repl", json!({ "code": "x + 8" }))
        .await
        .unwrap();
    assert_eq!(r2.content["ok"], true, "{}", r2.content);
    assert_eq!(r2.content["data"]["stdout"].as_str().unwrap().trim(), "29");

    // Reset clears prior bindings.
    let r3 = registry
        .execute("repl", json!({ "code": "'x' in globals()", "reset": true }))
        .await
        .unwrap();
    assert_eq!(r3.content["ok"], true, "{}", r3.content);
    assert_eq!(r3.content["data"]["stdout"].as_str().unwrap().trim(), "False");

    // Persistent sh session keeps env state.
    let sh1 = registry
        .execute("repl", json!({ "lang": "sh", "code": "export HZ_TEST_VAR=ok_sh" }))
        .await
        .unwrap();
    assert_eq!(sh1.content["ok"], true, "{}", sh1.content);
    assert_eq!(sh1.content["data"]["exit_code"], 0);

    let sh2 = registry
        .execute("repl", json!({ "lang": "sh", "code": "printf '%s' \"$HZ_TEST_VAR\"" }))
        .await
        .unwrap();
    assert_eq!(sh2.content["ok"], true, "{}", sh2.content);
    assert_eq!(sh2.content["data"]["stdout"], "ok_sh");

    // Persistent js session keeps vm bindings.
    let js1 = registry
        .execute("repl", json!({ "lang": "js", "code": "var n = 7; n * 6" }))
        .await
        .unwrap();
    assert_eq!(js1.content["ok"], true, "{}", js1.content);
    assert_eq!(js1.content["data"]["stdout"].as_str().unwrap().trim(), "42");

    let js2 = registry
        .execute("repl", json!({ "lang": "js", "code": "n + 1" }))
        .await
        .unwrap();
    assert_eq!(js2.content["ok"], true, "{}", js2.content);
    assert_eq!(js2.content["data"]["stdout"].as_str().unwrap().trim(), "8");
}

#[tokio::test]
async fn rsi_executes_all_seven_primitives_and_enforces_hip0369_boundaries() {
    let registry = ToolRegistry::with_defaults();
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().to_string_lossy().to_string();

    // 1. corpus decontam
    let corpus_file = dir.path().join("train.jsonl");
    std::fs::write(
        &corpus_file,
        "{\"text\":\"clean synthetic training text with zero benchmark overlap here today\"}\n",
    )
    .unwrap();
    let c = registry
        .execute(
            "rsi",
            json!({
                "action": "corpus",
                "op": "decontam",
                "workspace": ws,
                "path": "train.jsonl",
                "sealed_texts": ["completely disjoint sealed benchmark item one two three four five six seven eight nine ten eleven twelve thirteen"]
            }),
        )
        .await
        .unwrap();
    assert_eq!(c.content["ok"], true, "{}", c.content);
    assert_eq!(c.content["data"]["clean"], true);

    // 2. probe gateway alias refusal (HIP-0369 §14) + local checkpoint_sha
    let p_refused = registry
        .execute(
            "rsi",
            json!({
                "action": "probe",
                "op": "identity",
                "workspace": ws,
                "engine_url": "https://api.hanzo.ai"
            }),
        )
        .await
        .unwrap();
    assert_eq!(p_refused.content["ok"], false, "{}", p_refused.content);

    let ckpt_dir = dir.path().join("ckpt");
    std::fs::create_dir_all(&ckpt_dir).unwrap();
    std::fs::write(ckpt_dir.join("config.json"), "{\"model_type\":\"zen\"}").unwrap();

    let p_sha = registry
        .execute(
            "rsi",
            json!({
                "action": "probe",
                "op": "checkpoint_sha",
                "workspace": ws,
                "path": "ckpt"
            }),
        )
        .await
        .unwrap();
    assert_eq!(p_sha.content["ok"], true, "{}", p_sha.content);
    assert_eq!(
        p_sha.content["data"]["checkpoint_sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );

    // 3. edit nullspace_check (passes < 1e-12, rejects zero delta)
    let e_ok = registry
        .execute(
            "rsi",
            json!({
                "action": "edit",
                "op": "nullspace_check",
                "workspace": ws,
                "preserved_basis": [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                "delta": [0.0, 0.0, 0.25]
            }),
        )
        .await
        .unwrap();
    assert_eq!(e_ok.content["ok"], true, "{}", e_ok.content);
    assert_eq!(e_ok.content["data"]["passed"], true);

    // 4. quant parity_check
    let q_ok = registry
        .execute(
            "rsi",
            json!({
                "action": "quant",
                "op": "parity_check",
                "workspace": ws,
                "reference": [1.0, -2.0, 3.0, 0.5],
                "quantized": [1.001, -1.999, 3.001, 0.501],
                "format": "q8_0"
            }),
        )
        .await
        .unwrap();
    assert_eq!(q_ok.content["ok"], true, "{}", q_ok.content);
    assert!(q_ok.content["data"]["snr_db"].as_f64().unwrap() > 40.0);

    // 5. memory store + recall + sealed refusal
    let m_store = registry
        .execute(
            "rsi",
            json!({
                "action": "memory",
                "op": "store",
                "workspace": ws,
                "timescale": "project",
                "content": "Use bounded parallel jobs on shared nodes",
                "provenance": "run-123"
            }),
        )
        .await
        .unwrap();
    assert_eq!(m_store.content["ok"], true, "{}", m_store.content);

    let m_refused = registry
        .execute(
            "rsi",
            json!({
                "action": "memory",
                "op": "store",
                "workspace": ws,
                "timescale": "project",
                "content": "gpqa-exclusion-manifest-v1 leaked prompt",
                "provenance": "run-123"
            }),
        )
        .await
        .unwrap();
    assert_eq!(m_refused.content["ok"], false);
    assert_eq!(
        m_refused.content["error"]["code"],
        "HIP0369_BOUNDARY_REFUSAL"
    );

    // 6. harness inspect + forbidden boundary patch refusal
    let h_inspect = registry
        .execute("rsi", json!({ "action": "harness", "op": "inspect", "workspace": ws }))
        .await
        .unwrap();
    assert_eq!(h_inspect.content["ok"], true, "{}", h_inspect.content);

    let h_refused = registry
        .execute(
            "rsi",
            json!({
                "action": "harness",
                "op": "validate",
                "workspace": ws,
                "patch": { "sandbox": "off" }
            }),
        )
        .await
        .unwrap();
    assert_eq!(h_refused.content["ok"], false);
    assert_eq!(
        h_refused.content["error"]["code"],
        "HIP0369_BOUNDARY_REFUSAL"
    );

    // 7. eval mcnemar + wilson + read-only mutation refusal
    let ev_mc = registry
        .execute(
            "rsi",
            json!({ "action": "eval", "op": "mcnemar", "workspace": ws, "a": 50, "b": 1, "c": 11, "d": 10 }),
        )
        .await
        .unwrap();
    assert_eq!(ev_mc.content["ok"], true, "{}", ev_mc.content);
    assert!(ev_mc.content["data"]["p_value"].as_f64().unwrap() < 0.01);

    let ev_refused = registry
        .execute(
            "rsi",
            json!({ "action": "eval", "op": "bypass", "workspace": ws }),
        )
        .await
        .unwrap();
    assert_eq!(ev_refused.content["ok"], false);
    assert_eq!(
        ev_refused.content["error"]["code"],
        "HIP0369_BOUNDARY_REFUSAL"
    );
}
