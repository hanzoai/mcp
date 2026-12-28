//! Mirror Cloud research.clientRun. IAM owns 'by' and only Eval can file measurements.
use super::{is_sentinel, valid_label};
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

static RULES: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../schema/research-registration.json"))
        .expect("valid registration field inventory")
});

fn only(obj: &Map<String, Value>, group: &str) -> bool {
    let allowed = RULES[group].as_array().expect("field list");
    obj.keys()
        .all(|k| allowed.iter().any(|v| v.as_str() == Some(k)))
}

fn label<'a>(raw: Option<&'a Value>, field: &str) -> Result<Option<&'a str>, String> {
    let Some(v) = raw else {
        return Ok(None);
    };
    let name = v
        .as_str()
        .map(str::trim)
        .ok_or_else(|| format!("Invalid scientist {field}"))?;
    if is_sentinel(name) {
        return Ok(None);
    }
    if !valid_label(name) {
        return Err(format!("Invalid scientist {field}"));
    }
    Ok(Some(name))
}

// A report can state the controller and host. Granting a lease, writing a
// timestamp or attributing a measured score are separate server operations.
pub(super) fn project(
    row: &mut Map<String, Value>,
    explicit: Option<&Value>,
    defaults: &Map<String, Value>,
) -> Result<(), String> {
    if !only(row, "fields") {
        return Err("Unsupported run field. Register the protocol only. IAM supplies by and Eval files measurements, timestamps and receipts.".into());
    }
    for k in ["id", "benchmark"] {
        if row
            .get(k)
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty())
        {
            return Err(format!("Registration requires {k}"));
        }
    }
    let inline = row.remove("scientist");
    let mut scientist = Map::new();
    for obj in [explicit, inline.as_ref()].into_iter().flatten() {
        let inputs = obj
            .as_object()
            .filter(|v| only(v, "scientist"))
            .ok_or("Run scientist accepts only model, model_revision, harness and host")?;
        for (k, v) in inputs {
            if let Some(name) = label(Some(v), k)? {
                if scientist.get(k).is_some_and(|prev| prev != name) {
                    return Err(format!("Conflicting scientist {k}"));
                }
                scientist.insert(k.clone(), json!(name));
            }
        }
    }
    for (key, flat) in [
        ("model", "agent_model"),
        ("harness", "agent_harness"),
        ("host", "agent_host"),
    ] {
        let direct = row.remove(flat);
        let flat_value = label(direct.as_ref(), key)?;
        let nested = scientist.get(key).and_then(Value::as_str);
        if matches!((flat_value,nested),(Some(a),Some(b)) if a!=b) {
            return Err(format!("Conflicting {flat} and scientist.{key}"));
        }
        let name = match flat_value.or(nested) {
            Some(v) => v,
            None => match label(defaults.get(flat), key)? {
                Some(v) => v,
                None => continue,
            },
        };
        if key != "host" {
            row.insert(flat.into(), json!(name));
        }
        scientist.insert(key.into(), json!(name));
    }
    if !scientist.is_empty() {
        row.insert("scientist".into(), Value::Object(scientist));
    }
    for key in ["mcp_client", "experiment_group"] {
        if let Some(value) = defaults.get(key) {
            row.entry(key).or_insert_with(|| value.clone());
        }
    }
    Ok(())
}

// Historical scientist/v1 entries retain full trial information. A typed
// registration carries fewer fields, and cannot prove a shared trial.
pub(crate) fn declared(row: &Value) -> Option<Value> {
    let fields = row.get("scientist")?.as_object()?;
    let mut labels = Map::new();
    for key in ["model", "harness", "model_revision", "host"] {
        if let Ok(Some(label)) = label(fields.get(key), key) {
            labels.insert(key.into(), json!(label));
        }
    }
    (!labels.is_empty()).then_some(Value::Object(labels))
}

pub(crate) fn acknowledged(row: &Value) -> bool {
    row["project"].is_string()
        && row["recorded"].as_u64().is_some()
        && row["canonical"].as_u64().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_retains_declared_controller_and_system_without_claiming_measurement() {
        let defaults = json!({"agent_host":"host","agent_harness":"codex","mcp_client":"client","agent_model":"default-controller"});
        let mut row = json!({"id":"r","benchmark":"task","system":"subject","scientist":{"model":"controller","model_revision":"rev"}});
        let defaults = defaults.as_object().unwrap();
        project(row.as_object_mut().unwrap(), None, defaults).unwrap();
        assert_eq!(
            row["scientist"],
            json!({"host":"host","harness":"codex","model":"controller","model_revision":"rev"})
        );
        assert_eq!(row["agent_model"], "controller");
        assert_eq!(row["agent_harness"], "codex");
        assert_eq!(row["system"], "subject");
        assert_eq!(row["mcp_client"], "client");
        assert!(row.get("by").is_none() && row.get("agent_host").is_none());
        let before = row.clone();
        project(row.as_object_mut().unwrap(), None, defaults).unwrap();
        assert_eq!(row, before);
        assert_eq!(declared(&row), Some(row["scientist"].clone()));
    }

    #[test]
    fn reject_forged_authors_scores_and_conflicting_labels() {
        let mut row = json!({"id":"r","benchmark":"task"});
        for k in [
            "by",
            "when",
            "ended",
            "answered",
            "questions",
            "cost_usd",
            "measures",
            "receipt_sha256",
            "checkpoint_sha256",
            "evidence_refs",
            "project",
            "agent_host",
        ] {
            let mut changed = row.clone();
            changed[k] = json!(1);
            assert!(
                project(changed.as_object_mut().unwrap(), None, &Map::new()).is_err(),
                "{k}"
            );
        }
        row["agent_model"] = json!("controller");
        row["scientist"] = json!({"model":"different"});
        assert!(project(row.as_object_mut().unwrap(), None, &Map::new()).is_err());
        row["scientist"] = json!({"model":"controller","agent_id":"other"});
        assert!(project(row.as_object_mut().unwrap(), None, &Map::new()).is_err());
    }
}
