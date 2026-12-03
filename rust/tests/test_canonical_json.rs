//! A listing's digest and the bytes its signature covers must be the same in every runtime, so
//! the broker canonicalizes exactly as HIP-1471 §3 says (RFC 8785 over integers and NFC strings)
//! and reproduces HIP-1471's own vectors byte for byte. The fixtures are copied verbatim from
//! hanzoai/hips (`schemas/workspace-blueprint/v1/fixtures`); see `fixtures/hip-1471/README`.

use serde_json::Value;
use std::path::PathBuf;

use hanzo_mcp::broker::manifest::{canonical, sha256_hex};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hip-1471")
}

#[test]
fn every_hip_1471_digest_vector_is_reproduced_byte_for_byte() {
    let vectors: Value = serde_json::from_slice(&std::fs::read(fixtures().join("digest-vectors.json")).unwrap()).unwrap();
    let mut checked = 0;
    for v in vectors["vectors"].as_array().unwrap() {
        let name = v["name"].as_str().unwrap();
        let input: Vec<u8> = match (v.get("input"), v.get("file")) {
            (Some(Value::String(text)), _) => text.as_bytes().to_vec(),
            (_, Some(Value::String(file))) => std::fs::read(fixtures().join(file)).unwrap(),
            _ => continue,
        };
        let parsed: Value = serde_json::from_slice(&input).unwrap();
        let got = canonical(&parsed);
        if let Some(want) = v.get("canonical").and_then(Value::as_str) {
            assert_eq!(got, want, "{name}: canonical form differs");
        }
        let digest = format!("sha256:{}", sha256_hex(got.as_bytes()));
        assert_eq!(digest, v["digest"].as_str().unwrap(), "{name}: digest differs");
        checked += 1;
    }
    assert!(checked >= 9, "only {checked} vectors were checked");
}
