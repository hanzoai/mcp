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

pub(crate) fn assignment_schema() -> &'static Value {
    &RULES["assignment"]
}

pub(crate) fn has_assignment(payload: &Value) -> bool {
    payload.get("assignment").is_some()
        || payload
            .get("runs")
            .and_then(Value::as_array)
            .is_some_and(|runs| runs.iter().any(|row| row.get("assignment").is_some()))
}

/// Resolve assignment intent before provenance detection or run ID generation.
pub(crate) fn assigned_start(args: &Value) -> Result<bool, &'static str> {
    let inline = has_assignment(args);
    if !inline && !args.get("body").is_some_and(has_assignment) {
        return Ok(false);
    }
    if args.get("kind").is_some_and(|k| k != "run")
        || args.get("project").is_some_and(|p| p != "default")
    {
        return Err("A Tasks assignment is only valid on a run in the active default IAM project");
    }
    if args.get("body").is_some()
        && (inline
            || !args
                .as_object()
                .is_some_and(|o| only(o, "assignment_caller")))
    {
        return Err("Supply the run and its assignment together in one registration body");
    }
    Ok(true)
}

static TASK_ID: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        assignment_schema()["properties"]["workflow_id"]["pattern"]
            .as_str()
            .unwrap(),
    )
    .unwrap()
});
static SENSITIVE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::RegexBuilder::new(RULES["assignment_sensitive"].as_str().unwrap())
        .case_insensitive(true)
        .build()
        .unwrap()
});

fn safe_name(value: &str, kind: &str) -> bool {
    if value.is_empty()
        || value.len() > 128
        || value.contains("..")
        || SENSITIVE.is_match(value)
        || RULES["assignment_reserved"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(value)))
    {
        return false;
    }
    if kind == "task" {
        return TASK_ID.is_match(value);
    }
    let part = |s: &str| {
        s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
    };
    match value.split_once('/') {
        Some((org, name)) => kind == "model" && !org.contains('.') && part(org) && part(name),
        None => part(value),
    }
}

fn validate_assignment(row: &Map<String, Value>) -> Result<(), String> {
    let schema = assignment_schema();
    let required = schema["required"].as_array().unwrap();
    let fields = &schema["properties"];
    let bounds = &fields["attempt"];
    let a = &row["assignment"];
    if !a.as_object().is_some_and(|o| {
        o.len() == required.len() && required.iter().all(|k| o.contains_key(k.as_str().unwrap()))
    }) || !fields["namespace"]["enum"]
        .as_array()
        .unwrap()
        .contains(&a["namespace"])
        || !["workflow_id", "execution_id"]
            .iter()
            .all(|k| a[*k].as_str().is_some_and(|s| safe_name(s, "task")))
        || !a["attempt"].as_u64().is_some_and(|n| {
            n >= bounds["minimum"].as_u64().unwrap() && n <= bounds["maximum"].as_u64().unwrap()
        })
    {
        return Err("Expected an exact Tasks namespace, workflow_id, execution_id and positive 32-bit attempt".into());
    }
    let model = row.get("system").or_else(|| row.get("reader"));
    if !row
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(|s| safe_name(s, "run"))
        || !model
            .and_then(Value::as_str)
            .is_some_and(|s| safe_name(s, "model"))
        || row.get("reader").is_some_and(|v| Some(v) != model)
    {
        return Err(
            "Assignment requires an explicit run ID and a consistent workload system or reader"
                .into(),
        );
    }
    Ok(())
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
    if row.contains_key("assignment") {
        validate_assignment(row)?;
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
        if row.contains_key("assignment") && defaults.contains_key(flat) {
            let caller = label(defaults.get(flat), key)?;
            if flat_value
                .or(nested)
                .is_some_and(|name| Some(name) != caller)
            {
                return Err(format!("Conflicting assignment declaration for {flat}"));
            }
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

pub(crate) fn acknowledged(row: &Value, assigned: bool) -> bool {
    if assigned {
        return row["project"] == "default"
            && row["assignment_count"].as_u64() == Some(1)
            && row["recorded"].as_u64().is_some_and(|n| n <= 1)
            && row["canonical"].as_u64().is_some_and(|n| n > 0);
    }
    row["project"].is_string()
        && row["recorded"].as_u64().is_some()
        && row["canonical"].as_u64().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assigned_item() -> Value {
        json!({
            "id":"experiment","benchmark":"suite","system":"series/target",
            "assignment":{"namespace":"gpu-jobs","workflow_id":"task:group","execution_id":"execution.1","attempt":1}
        })
    }

    #[test]
    fn assigned_run_round_trips_and_replay_requires_the_count() {
        let mut item = assigned_item();
        item["scientist"] = json!({"model":"controller","harness":"runner"});
        let args = json!({"action":"start","kind":"run","project":"default","body":item});
        assert_eq!(assigned_start(&args), Ok(true));
        let submit = |body| super::super::record("/v1/research/runs", body, None, &Map::new());
        let registration = submit(item.clone()).unwrap();
        assert!(has_assignment(&registration));
        assert_eq!(registration["runs"][0]["assignment"], item["assignment"]);
        assert_eq!(registration["runs"][0]["system"], "series/target");
        assert_eq!(registration["runs"][0]["agent_model"], "controller");
        assert_eq!(registration["runs"][0]["agent_harness"], "runner");
        assert_eq!(submit(registration.clone()).unwrap(), registration);
        assert!(submit(json!({"runs":[item,item]})).is_err());
        item["assignment"]["namespace"] = json!("gpu");
        item["assignment"]["attempt"] = json!(i32::MAX);
        assert!(submit(item).is_ok());

        let mut ack = json!({"project":"default","recorded":1,"canonical":1,"assignment_count":1});
        assert!(acknowledged(&ack, true));
        ack["recorded"] = json!(0);
        assert!(acknowledged(&ack, true));
        for (k, v) in [
            ("project", json!("other")),
            ("assignment_count", Value::Null),
            ("assignment_count", json!(2)),
            ("assignment_count", json!("1")),
            ("canonical", json!(0)),
            ("recorded", json!(2)),
        ] {
            let mut invalid = ack.clone();
            invalid[k] = v;
            assert!(!acknowledged(&invalid, true));
        }
        ack.as_object_mut().unwrap().remove("assignment_count");
        assert!(!acknowledged(&ack, true));
        assert!(acknowledged(&ack, false));
    }

    #[test]
    fn assigned_run_refuses_missing_fields_and_inconsistent_scope() {
        let item = assigned_item();
        let submit = |body| super::super::record("/v1/research/runs", body, None, &Map::new());
        for field in ["namespace", "workflow_id", "execution_id", "attempt"] {
            let mut row = item.clone();
            row["assignment"].as_object_mut().unwrap().remove(field);
            assert!(submit(row).is_err());
        }
        for (key, v) in [
            ("namespace", json!("science")),
            ("workflow_id", json!("unknown")),
            ("workflow_id", json!("x".repeat(129))),
            ("workflow_id", json!("token-invalid")),
            ("execution_id", json!("path/job")),
            ("execution_id", json!(" leading")),
            ("attempt", json!(0)),
            ("attempt", json!(-1)),
            ("attempt", json!(1.5)),
            ("attempt", json!(2147483648_u64)),
            ("attempt", json!("1")),
            ("job_id", json!("alias")),
            ("run_id", json!("alias")),
            ("worker", json!("machine")),
            ("autonomous", json!(true)),
            ("model", json!("subject")),
        ] {
            let mut row = item.clone();
            row["assignment"][key] = v;
            assert!(submit(row).is_err(), "{key}");
        }
        for (key, v) in [
            ("project", json!("other")),
            ("project", Value::Null),
            ("kind", json!("study")),
            ("kind", json!("experiment")),
            ("by", json!("person")),
            ("assignment", item["assignment"].clone()),
        ] {
            let mut args = json!({"body":item});
            args[key] = v;
            assert!(assigned_start(&args).is_err(), "{key}");
        }
        for (key, v) in [
            ("id", json!("")),
            ("system", json!("unknown")),
            ("reader", json!("other")),
            ("by", json!("person")),
            ("measures", json!({})),
            ("assignment", Value::Null),
        ] {
            let mut row = item.clone();
            row[key] = v;
            assert!(submit(row).is_err(), "{key}");
        }
        let mut row = item;
        row["scientist"] = json!({"model":"second"});
        let defaults = json!({"agent_model":"first"});
        assert!(project(
            row.as_object_mut().unwrap(),
            None,
            defaults.as_object().unwrap()
        )
        .is_err());
    }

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
