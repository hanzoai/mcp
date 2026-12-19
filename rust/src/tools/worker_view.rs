//! Single-worker view. Only the latest authenticated heartbeat can establish
//! an event subscription. Registration data can outlive a daemon upgrade.
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

pub(super) fn is_fresh(beat: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    (0..=90_000).contains(&now.signed_duration_since(beat).num_milliseconds())
}

pub(super) fn view(id: &str, row: &Value, now: DateTime<Utc>) -> Option<Value> {
    if row["execution"]["workflowId"] != id
        || row["execution"]["runId"] != id
        || row["type"]["name"] != "fleet.worker"
        || row["taskQueue"] != "fleet"
    {
        return None;
    }
    let beat = row["lastHeartbeatTime"]
        .as_str()
        .and_then(|v| DateTime::parse_from_rfc3339(v).ok());
    let age = beat.map(|t| now.signed_duration_since(t).num_milliseconds());
    let live = beat.is_some_and(|t| is_fresh(t.to_utc(), now));
    let latest = ["lastHeartbeatDetails", "heartbeatDetails", "details"]
        .iter()
        .find_map(|&k| row.get(k).filter(|v| !v.is_null()));
    let values = latest.filter(|_| live).unwrap_or(&Value::Null);
    let field = |name: &str| {
        values[name].as_str().filter(|s| {
            !s.is_empty()
                && s.len() <= 80
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_./-".contains(&c))
        })
    };
    let busy = values["busy"].as_bool();
    let reason = busy
        .filter(|&v| v)
        .and_then(|_| field("busy_reason").or_else(|| field("busyReason")));
    Some(json!({
        "id":id,
        "last_heartbeat":beat.map(|t| t.to_rfc3339()),
        "age_ms":age,
        "heartbeat_fresh":live,
        "busy":busy,
        "busy_reason":reason,
        "sse_connected":values["sse_connected"].as_bool(),
        "version":field("version"),
        "revision":field("revision"),
        "dispatch":field("dispatch")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_freshness_or_missing_detail_means_unknown() {
        let now = DateTime::parse_from_rfc3339("2026-12-19T17:00:00Z")
            .unwrap()
            .to_utc();
        let mut a = json!({"execution":{"workflowId":"dev","runId":"dev"},
            "type":{"name":"fleet.worker"},"taskQueue":"fleet",
            "lastHeartbeatTime":"2026-12-19T16:59:58Z",
            "details":{"sse_connected":true, "version":"old"},
            "lastHeartbeatDetails":{"busy":false,"busy_reason":"old","token":"private"}});
        let v = view("dev", &a, now).unwrap();
        assert_eq!(v["age_ms"], 2000);
        assert_eq!(v["busy"], false);
        for field in ["version", "sse_connected", "busy_reason"] {
            assert!(v[field].is_null());
        }
        assert!(!v.to_string().contains("private"));
        for timestamp in ["bad", "2026-12-19T17:00:01Z", "2026-12-19T16:58:29Z"] {
            a["lastHeartbeatTime"] = json!(timestamp);
            let v = view("dev", &a, now).unwrap();
            assert_eq!(v["heartbeat_fresh"], false);
            assert!(v["busy"].is_null());
        }
        a["execution"]["runId"] = json!("other");
        assert!(view("dev", &a, now).is_none());
    }
}
