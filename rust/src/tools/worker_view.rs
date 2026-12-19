//! Single-worker view. Only the latest authenticated heartbeat can establish
//! an event subscription. Registration data can outlive a daemon upgrade.
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

pub(super) fn is_fresh(beat: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    let age = now.signed_duration_since(beat);
    age >= chrono::Duration::zero() && age <= chrono::Duration::seconds(90)
}

// The registration can outlive a reboot. Never merge it into current
// telemetry or return the host's free-form error, command or input.
fn registration(input: &Value) -> Value {
    let version = input["version"].as_str().filter(|s| {
        let tag = s.strip_prefix("hanzod/").unwrap_or(s);
        let mut parts = tag.trim_start_matches('v').split('.');
        s.len() <= 48
            && (0..3).all(|_| {
                parts
                    .next()
                    .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            })
            && parts.next().is_none()
    });
    let link = &input["deviceLink"];
    let summary = link.as_object().map(|_| {
        json!({
            "registered":link["registered"].as_bool(),
            "revoked":link["revoked"].as_bool(),
            "http_status":link["status"].as_u64().filter(|s| (100..=599).contains(s)),
            "observed_unix":link["at"].as_u64().filter(|t| *t > 0)
        })
    });
    json!({"version": version, "device_link":summary})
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
    let state = match row["status"].as_str() {
        Some("ACTIVITY_TASK_STATE_STARTED") => "started",
        Some("ACTIVITY_TASK_STATE_SCHEDULED") => "scheduled",
        Some(
            "ACTIVITY_TASK_STATE_COMPLETED"
            | "ACTIVITY_TASK_STATE_CANCELED"
            | "ACTIVITY_TASK_STATE_FAILED"
            | "ACTIVITY_TASK_STATE_TIMED_OUT",
        ) => "closed",
        _ => "unknown",
    };
    let live =
        matches!(state, "scheduled" | "started") && beat.is_some_and(|t| is_fresh(t.to_utc(), now));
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
        "activity_state":state,
        "registration":registration(&row["input"]),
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
    fn registration_is_separate_and_never_reflects_arbitrary_input() {
        let now = Utc::now();
        let row = json!({"execution":{"workflowId":"host","runId":"host"},
            "type":{"name":"fleet.worker"},"taskQueue":"fleet",
            "status":"ACTIVITY_TASK_STATE_STARTED","lastHeartbeatTime":now,
            "input":{"version":"hanzod/0.6.8","sse_connected":true,"busy":false,
                "deviceLink":{"registered":false,"revoked":false,"status":401,"at":17,"error":"private"},
                "command":"private","key":"private"}});
        let v = view("host", &row, now).unwrap();
        assert_eq!(v["registration"]["version"], "hanzod/0.6.8");
        assert_eq!(v["registration"]["device_link"]["http_status"], 401);
        assert_eq!(v["registration"]["device_link"]["registered"], false);
        assert!(v["version"].is_null() && v["busy"].is_null() && v["sse_connected"].is_null());
        assert!(!v.to_string().contains("private"));
        let untrusted = registration(
            &json!({"version":"hanzod/0.6.private","deviceLink":{"status":1200,"registered":"true","at":-1}}),
        );
        assert!(untrusted["version"].is_null());
        assert!(untrusted["device_link"]
            .as_object()
            .unwrap()
            .values()
            .all(Value::is_null));
    }

    #[test]
    fn a_recent_beat_cannot_revive_a_closed_or_unknown_registration() {
        let now = Utc::now();
        for status in ["CANCELED", "COMPLETED", "FAILED", "TIMED_OUT", "UNKNOWN"] {
            let row = json!({"execution":{"workflowId":"host","runId":"host"},
                "type":{"name":"fleet.worker"},"taskQueue":"fleet",
                "status":format!("ACTIVITY_TASK_STATE_{status}"),"lastHeartbeatTime":now,
                "lastHeartbeatDetails":{"busy":false,"sse_connected":true}});
            let v = view("host", &row, now).unwrap();
            assert_eq!(v["heartbeat_fresh"], false);
            assert!(v["busy"].is_null() && v["sse_connected"].is_null());
        }
        let ns = chrono::Duration::nanoseconds(1);
        let start = now - chrono::Duration::seconds(90);
        assert!(is_fresh(start, now));
        assert!(!is_fresh(start - ns, now));
        assert!(!is_fresh(now + ns, now));
    }

    #[test]
    fn no_freshness_or_missing_detail_means_unknown() {
        let now = DateTime::parse_from_rfc3339("2026-12-19T17:00:00Z")
            .unwrap()
            .to_utc();
        let mut a = json!({"execution":{"workflowId":"dev","runId":"dev"},
            "type":{"name":"fleet.worker"},"taskQueue":"fleet",
            "status":"ACTIVITY_TASK_STATE_SCHEDULED",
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
