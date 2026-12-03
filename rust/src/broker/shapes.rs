//! HIP-1471 §6's one list of credential shapes (`secret-shapes.json` from hanzoai/hips, its
//! patterns embedded verbatim in `secret-shapes.patterns.json`): a string matching any pattern
//! is a raw secret where none belongs (WB006). The patterns use lookaround, which the `regex`
//! crate does not read; `fancy-regex` reads them as written. `rust/tests/test_secret_shapes.rs`
//! reproduces every vector of the HIP's file (kept base64-encoded, since its vectors are
//! credential-shaped and secret scanners rightly flag them).

use serde::Deserialize;
use std::sync::OnceLock;

/// The HIP-1471 patterns, verbatim.
pub const SHAPES: &str = include_str!("secret-shapes.patterns.json");

#[derive(Deserialize)]
struct File {
    patterns: Vec<Pattern>,
}

#[derive(Deserialize)]
struct Pattern {
    name: String,
    pattern: String,
}

fn compiled() -> &'static [(String, fancy_regex::Regex)] {
    static ONCE: OnceLock<Vec<(String, fancy_regex::Regex)>> = OnceLock::new();
    ONCE.get_or_init(|| {
        let f: File = serde_json::from_str(SHAPES).expect("secret-shapes.json is HIP-1471's and must parse");
        f.patterns
            .into_iter()
            .map(|p| {
                let re = fancy_regex::Regex::new(&p.pattern).unwrap_or_else(|e| panic!("secret shape {}: {e}", p.name));
                (p.name, re)
            })
            .collect()
    })
}

/// The name of the first credential shape `text` matches, if any.
pub fn credential(text: &str) -> Option<&'static str> {
    // A match error is a pattern exceeding its backtrack limit on this input: treat it as a
    // match, so a string nobody could judge is refused rather than let through.
    compiled().iter().find(|(_, re)| re.is_match(text).unwrap_or(true)).map(|(n, _)| n.as_str())
}
