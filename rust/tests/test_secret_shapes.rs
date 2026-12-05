//! HIP-1471 §6: every runtime reproduces `secret-shapes.json`'s vectors. The file is kept
//! base64-encoded (`fixtures/hip-1471/secret-shapes.json.b64`) because its vectors are shaped
//! like credentials; this test decodes it, checks it is byte for byte the file the embedded
//! patterns were taken from, and that the broker matches every vector as the HIP says.

use base64::Engine;
use serde_json::Value;

use hanzo_mcp::broker::manifest::sha256_hex;
use hanzo_mcp::broker::shapes::{credential, SHAPES};

#[test]
fn every_hip_1471_secret_shape_vector_is_reproduced() {
    let b64 = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/hip-1471/secret-shapes.json.b64")).unwrap();
    let raw = base64::engine::general_purpose::STANDARD.decode(b64.split_whitespace().collect::<String>()).unwrap();
    let embedded: Value = serde_json::from_str(SHAPES).unwrap();
    assert_eq!(embedded["sha256"].as_str(), Some(sha256_hex(&raw).as_str()), "the fixture is not the file the patterns came from");
    let hip: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(hip["patterns"], embedded["patterns"], "the embedded patterns differ from HIP-1471's");
    let vectors = hip["vectors"].as_array().unwrap();
    assert!(vectors.len() >= 21);
    for v in vectors {
        let text = v["text"].as_str().unwrap();
        let want = v["match"].as_bool().unwrap();
        assert_eq!(credential(text).is_some(), want, "vector {}: expected match={want}, got {:?}", v["name"].as_str().unwrap_or(""), credential(text));
    }
}
