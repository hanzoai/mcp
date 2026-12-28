//! Shared parameter validation for the Zoo MCP tool.
use super::zoo_schema::ZOO_DESCENDANT_RELATIONS;
use serde_json::Value;

pub(crate) fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn validate_segment(raw: &str, field: &str) -> std::result::Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(format!("{field} required"));
    }
    if s.len() > 256
        || s == "."
        || s.chars().any(char::is_control)
        || s.contains('/')
        || s.contains('\\')
        || s.contains('?')
        || s.contains('#')
        || s.contains("..")
        || s.chars().any(char::is_whitespace)
    {
        return Err(format!("invalid {field} {raw:?}"));
    }
    Ok(encode_segment(s))
}

pub(crate) fn validate_org(raw: &str) -> std::result::Result<String, String> {
    let org = raw.trim();
    if org.is_empty() {
        return Err("org cannot be empty".into());
    }
    if org.len() > 128
        || !org
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    {
        return Err(format!(
            "invalid org slug {raw:?}: use letters, digits, '.', '_', or '-'"
        ));
    }
    Ok(org.to_string())
}

pub(crate) fn validate_descendant_relation(
    params: &Value,
) -> std::result::Result<Option<String>, String> {
    let Some(v) = params.get("relation") else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or_else(|| {
        format!(
            "relation must be one of: {}",
            ZOO_DESCENDANT_RELATIONS.join(", ")
        )
    })?;
    let trimmed = s.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !ZOO_DESCENDANT_RELATIONS.contains(&trimmed.as_str()) {
        return Err(format!(
            "relation must be one of: {}",
            ZOO_DESCENDANT_RELATIONS.join(", ")
        ));
    }
    Ok(Some(trimmed))
}

pub(crate) fn str_param<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = params
            .get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s);
        }
    }
    None
}

pub(crate) fn opt_bool(params: &Value, key: &str) -> std::result::Result<Option<bool>, String> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(b) = v.as_bool() {
        return Ok(Some(b));
    }
    if let Some(s) = v.as_str() {
        match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => return Ok(Some(true)),
            "false" | "0" => return Ok(Some(false)),
            _ => {}
        }
    }
    Err(format!("{key} must be a boolean"))
}

pub(crate) fn opt_u64(params: &Value, key: &str) -> std::result::Result<Option<u64>, String> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(n) = v.as_u64() {
        return Ok(Some(n));
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return Ok(None);
        }
        if let Ok(n) = t.parse::<u64>() {
            return Ok(Some(n));
        }
    }
    Err(format!("{key} must be a non-negative integer"))
}
