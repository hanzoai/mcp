//! fs against python-sdk's contract: `uri` (or `path`), the unified
//! `{ok, data, error, meta}` envelope, hashes as `sha256:<hex>`, `write` that
//! only creates, and `apply_patch` guarded by the hash a read returned.

use hanzo_mcp::tools::{FsTool, FsToolArgs};
use serde_json::{json, Value};
use tempfile::TempDir;

async fn fs(args: Value) -> Value {
    let args: FsToolArgs = serde_json::from_value(args).unwrap();
    serde_json::from_str(&FsTool::new().execute(args).await.unwrap()).unwrap()
}

fn at(dir: &TempDir, name: &str) -> String {
    dir.path().join(name).display().to_string()
}

#[tokio::test]
async fn write_creates_and_read_numbers_lines_with_the_hash() {
    let d = TempDir::new().unwrap();
    let f = at(&d, "sub/a.txt");
    let w = fs(json!({"action": "write", "uri": f, "content": "one\ntwo\nthree\n"})).await;
    assert_eq!(w["ok"], true, "{w}");
    assert_eq!(w["meta"]["action"], "write");
    let hash = w["data"]["hash"].as_str().unwrap().to_string();
    assert!(hash.starts_with("sha256:") && hash.len() == 71);

    let r = fs(json!({"action": "read", "path": f, "offset": 1, "limit": 1})).await;
    assert_eq!(r["data"]["text"], "     2│two");
    assert_eq!(r["data"]["total_lines"], 3);
    assert_eq!(r["data"]["hash"], hash);
    assert!(r["data"]["uri"].as_str().unwrap().starts_with("file:///"));

    let again = fs(json!({"action": "write", "uri": f, "content": "x"})).await;
    assert_eq!((again["ok"].clone(), again["error"]["code"].clone()), (json!(false), json!("CONFLICT")));
}

#[tokio::test]
async fn apply_patch_needs_the_current_hash_and_a_unique_match() {
    let d = TempDir::new().unwrap();
    let f = at(&d, "b.txt");
    std::fs::write(&f, "alpha beta beta\n").unwrap();
    let hash = fs(json!({"action": "stat", "uri": f})).await["data"]["hash"].as_str().unwrap().to_string();

    let stale = fs(json!({"action": "apply_patch", "uri": f, "old_text": "alpha", "new_text": "A", "base_hash": "sha256:0"})).await;
    assert_eq!(stale["error"]["code"], "CONFLICT");
    let twice = fs(json!({"action": "apply_patch", "uri": f, "old_text": "beta", "new_text": "B", "base_hash": hash})).await;
    assert_eq!(twice["error"]["code"], "INVALID_PARAMS");

    let ok = fs(json!({"action": "apply_patch", "uri": f, "old_text": "alpha", "new_text": "A", "base_hash": hash})).await;
    assert_eq!(ok["data"]["previous_hash"], hash);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "A beta beta\n");
}

/// hanzo-inc/cloud#758: one call edits a file. A model that sends uri, old_text and
/// new_text without a prior read is not refused into a read-then-retry loop; the
/// unique match is the guard, and a base_hash, when sent, is still checked.
#[tokio::test]
async fn apply_patch_edits_in_one_call_without_a_prior_read() {
    let d = TempDir::new().unwrap();
    let f = at(&d, "c.txt");
    std::fs::write(&f, "one\ntwo\nthree\n").unwrap();

    let ok = fs(json!({"action": "apply_patch", "uri": f, "old_text": "two", "new_text": "2"})).await;
    assert_eq!(ok["ok"], true, "{ok}");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "one\n2\nthree\n");
    assert!(ok["data"]["previous_hash"].as_str().unwrap().starts_with("sha256:"));

    // Without a hash, an ambiguous or absent match is still refused, and nothing changes.
    std::fs::write(&f, "x x\n").unwrap();
    let twice = fs(json!({"action": "apply_patch", "uri": f, "old_text": "x", "new_text": "y"})).await;
    assert_eq!(twice["error"]["code"], "INVALID_PARAMS");
    let none = fs(json!({"action": "apply_patch", "uri": f, "old_text": "z", "new_text": "y"})).await;
    assert_eq!(none["error"]["code"], "NOT_FOUND");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "x x\n");
}

/// The schema tells the model what apply_patch takes, so it does not guess.
#[tokio::test]
async fn the_schema_says_what_apply_patch_takes() {
    let schema = serde_json::to_string(&hanzo_mcp::tools::FsToolDefinition::new()).unwrap();
    assert!(schema.contains("apply_patch: uri, old_text (must match exactly once), new_text"), "{schema}");
    assert!(schema.contains("base_hash") && schema.contains("optional"), "{schema}");
}

#[tokio::test]
async fn list_walks_to_depth_filters_and_pages() {
    let d = TempDir::new().unwrap();
    for f in ["a.rs", "b.txt", "src/c.rs", "src/deep/d.rs"] {
        let p = d.path().join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "x").unwrap();
    }
    let root = d.path().display().to_string();
    let one = fs(json!({"action": "list", "uri": root})).await;
    let names: Vec<&str> = one["data"]["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["a.rs", "b.txt", "src"]);
    assert_eq!(one["data"]["entries"][2]["is_dir"], true);

    let deep = fs(json!({"action": "list", "uri": root, "depth": 3, "pattern": "*.rs"})).await;
    let names: Vec<&str> = deep["data"]["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["a.rs"], "a directory that fails the pattern is not entered: {deep}");

    let page = fs(json!({"action": "list", "uri": root, "limit": 2})).await;
    assert_eq!(page["data"]["paging"], json!({"cursor": "2", "more": true, "total": 3}));
    let rest = fs(json!({"action": "list", "uri": root, "limit": 2, "cursor": "2"})).await;
    assert_eq!(rest["data"]["entries"][0]["name"], "src");
}

#[tokio::test]
async fn search_text_finds_lines_under_a_glob() {
    let d = TempDir::new().unwrap();
    std::fs::write(d.path().join("a.rs"), "fn main() {}\nlet needle = 1;\n").unwrap();
    std::fs::write(d.path().join("b.txt"), "needle\n").unwrap();
    let s = fs(json!({"action": "search_text", "pattern": "needle", "uri": d.path().display().to_string(), "glob": "*.rs"})).await;
    let m = s["data"]["matches"].as_array().unwrap();
    assert_eq!(m.len(), 1, "{s}");
    assert_eq!((m[0]["line"].clone(), m[0]["text"].clone()), (json!(2), json!("let needle = 1;")));
}

#[tokio::test]
async fn patch_applies_the_rust_grammar() {
    let d = TempDir::new().unwrap();
    std::fs::write(d.path().join("u.txt"), "keep\nold\n").unwrap();
    std::fs::write(d.path().join("gone.txt"), "x").unwrap();
    // Absolute paths: a test that changed the process's cwd would break every patch beside it.
    let (new, u, gone) = (at(&d, "new.txt"), at(&d, "u.txt"), at(&d, "gone.txt"));
    let input = format!("*** Begin Patch\n*** Add File: {new}\n+hello\n*** Update File: {u}\n@@\n keep\n-old\n+new\n*** Delete File: {gone}\n*** End Patch");
    let p = fs(json!({"action": "patch", "input": input})).await;
    assert_eq!(p["data"]["success"], true, "{p}");
    assert_eq!(std::fs::read_to_string(d.path().join("new.txt")).unwrap(), "hello\n");
    assert_eq!(std::fs::read_to_string(d.path().join("u.txt")).unwrap(), "keep\nnew\n");
    assert!(!d.path().join("gone.txt").exists());
}

/// A patch that updates `file` (an absolute path, so no test depends on the process's cwd).
fn update(file: &str, hunks: &str) -> Value {
    json!({"action": "patch", "input": format!("*** Begin Patch\n*** Update File: {file}\n{hunks}*** End Patch")})
}

#[tokio::test]
async fn patch_with_an_unmatched_hunk_fails_and_writes_nothing() {
    let d = TempDir::new().unwrap();
    let f = at(&d, "u.txt");
    std::fs::write(&f, "alpha\nbeta\ngamma\n").unwrap();
    let p = fs(update(&f, "@@\n-alpha\n+ALPHA\n@@\n-does-not-exist\n+X\n")).await;
    assert_eq!(p["data"]["success"], false, "{p}");
    assert_eq!(p["data"]["results"][0]["success"], false, "{p}");
    assert!(p["data"]["results"][0]["error"].as_str().unwrap().contains("Hunk 2"), "{p}");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "alpha\nbeta\ngamma\n", "a half-applied patch reached the disk");
}

#[tokio::test]
async fn patch_counts_the_hunks_it_applied() {
    let d = TempDir::new().unwrap();
    let f = at(&d, "u.txt");
    std::fs::write(&f, "alpha\nbeta\ngamma\n").unwrap();
    let p = fs(update(&f, "@@\n-alpha\n+ALPHA\n@@\n-gamma\n+GAMMA\n")).await;
    assert_eq!(p["data"]["success"], true, "{p}");
    assert_eq!(p["data"]["results"][0]["hunks_applied"], 2, "{p}");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "ALPHA\nbeta\nGAMMA\n");
}

#[tokio::test]
async fn patch_inserts_right_after_its_anchor_and_keeps_the_trailing_newline() {
    let d = TempDir::new().unwrap();
    let f = at(&d, "i.txt");
    std::fs::write(&f, "fn a() {}\nfn b() {}\n").unwrap();
    let p = fs(update(&f, "@@ fn a() {}\n+fn inserted() {}\n")).await;
    assert_eq!(p["data"]["success"], true, "{p}");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "fn a() {}\nfn inserted() {}\nfn b() {}\n");
}

#[tokio::test]
async fn patch_insertion_without_its_anchor_fails_and_writes_nothing() {
    let d = TempDir::new().unwrap();
    let f = at(&d, "i.txt");
    std::fs::write(&f, "fn a() {}\n").unwrap();
    let p = fs(update(&f, "@@ fn missing() {}\n+fn inserted() {}\n")).await;
    assert_eq!(p["data"]["results"][0]["success"], false, "{p}");
    assert!(p["data"]["results"][0]["error"].as_str().unwrap().contains("anchor"), "{p}");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "fn a() {}\n");
}

#[tokio::test]
async fn patch_replaces_after_its_anchor_not_at_the_first_match() {
    let d = TempDir::new().unwrap();
    let f = at(&d, "r.py");
    let before = "def f():\n    x = 1\ndef g():\n    x = 1\n";
    for (hunks, after) in [
        ("@@ def g():\n-    x = 1\n+    x = 2\n", "def f():\n    x = 1\ndef g():\n    x = 2\n"),
        ("@@ def g():\n-def g():\n+def h():\n", "def f():\n    x = 1\ndef h():\n    x = 1\n"),
        ("@@ -1,2 +1,2 @@\n-def f():\n+def e():\n", "def e():\n    x = 1\ndef g():\n    x = 1\n"),
    ] {
        std::fs::write(&f, before).unwrap();
        let p = fs(update(&f, hunks)).await;
        assert_eq!(p["data"]["success"], true, "{p}");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), after);
    }
}

#[tokio::test]
async fn patch_replacement_without_its_anchor_fails_and_writes_nothing() {
    let d = TempDir::new().unwrap();
    let f = at(&d, "r.py");
    std::fs::write(&f, "def f():\n    x = 1\n").unwrap();
    let p = fs(update(&f, "@@ def missing():\n-    x = 1\n+    x = 2\n")).await;
    assert_eq!(p["data"]["results"][0]["success"], false, "{p}");
    assert!(p["data"]["results"][0]["error"].as_str().unwrap().contains("anchor"), "{p}");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "def f():\n    x = 1\n");
}

#[tokio::test]
async fn a_failed_file_does_not_stop_the_next_one() {
    let d = TempDir::new().unwrap();
    let (bad, good) = (at(&d, "bad.txt"), at(&d, "good.txt"));
    std::fs::write(&bad, "one\n").unwrap();
    std::fs::write(&good, "two\n").unwrap();
    let input = format!(
        "*** Begin Patch\n*** Update File: {bad}\n@@\n-nope\n+x\n*** Update File: {good}\n@@\n-two\n+TWO\n*** End Patch"
    );
    let p = fs(json!({"action": "patch", "input": input})).await;
    assert_eq!(p["data"]["success"], false, "{p}");
    assert_eq!(p["data"]["results"][0]["success"], false, "{p}");
    assert_eq!(p["data"]["results"][1]["success"], true, "{p}");
    assert_eq!(std::fs::read_to_string(&bad).unwrap(), "one\n");
    assert_eq!(std::fs::read_to_string(&good).unwrap(), "TWO\n");
}

#[tokio::test]
async fn mv_mkdir_and_a_guarded_rm() {
    let d = TempDir::new().unwrap();
    let dir = at(&d, "x/y");
    assert_eq!(fs(json!({"action": "mkdir", "uri": dir})).await["data"]["created"], true);
    assert_eq!(fs(json!({"action": "mkdir", "uri": dir})).await["data"]["created"], false);
    std::fs::write(at(&d, "f"), "1").unwrap();
    let m = fs(json!({"action": "mv", "uri": at(&d, "f"), "destination": at(&d, "x/y/g")})).await;
    assert_eq!(m["data"]["moved"], true);
    assert_eq!(fs(json!({"action": "rm", "uri": at(&d, "x")})).await["error"]["code"], "INVALID_PARAMS");
    assert_eq!(fs(json!({"action": "rm", "uri": at(&d, "x"), "confirm": true})).await["data"]["removed"], true);
    assert!(!d.path().join("x").exists());
}

#[tokio::test]
async fn paths_are_absolute_and_actions_are_named() {
    assert_eq!(fs(json!({"action": "read", "uri": "relative.txt"})).await["error"]["message"], "Path must be absolute");
    let bad = fs(json!({"action": "edit", "uri": "/tmp/x"})).await;
    assert!(bad["error"]["message"].as_str().unwrap().starts_with("Unknown action 'edit'. Available: read, write, stat, list"));
    let help = fs(json!({})).await;
    assert_eq!(help["data"]["actions"].as_array().unwrap().len(), 10);
}

#[tokio::test]
async fn an_image_reads_as_pixels() {
    let d = TempDir::new().unwrap();
    let png = [0x89, b'P', b'N', b'G', 13, 10, 26, 10];
    std::fs::write(d.path().join("i.png"), png).unwrap();
    let r = fs(json!({"action": "read", "uri": at(&d, "i.png")})).await;
    assert_eq!(r["data"]["mime"], "image/png");
    assert_eq!(r["data"]["image"]["data"], "iVBORw0KGgo=");
}
