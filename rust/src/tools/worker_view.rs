//! Single-worker view. Only the latest authenticated heartbeat can establish
//! an event subscription. Registration data can outlive a daemon upgrade.
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

pub(super) fn is_fresh(beat: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    let age = now.signed_duration_since(beat);
    age >= chrono::Duration::zero() && age <= chrono::Duration::seconds(90)
}

// A build describes compiled support. It says nothing about the active
// device or model. Only project these fields from the newest live heartbeat.
fn embedded_build(raw: &Value) -> Option<Value> {
    let version = raw["version"].as_str()?;
    let mut parts = version.split('.');
    if version.len() > 48
        || !(0..3).all(|_| {
            parts
                .next()
                .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        })
        || parts.next().is_some()
    {
        return None;
    }
    let revision = raw["revision"]
        .as_str()
        .filter(|v| (7..=64).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_hexdigit()));
    let backends = raw["backends"].as_array()?;
    if backends.is_empty() || backends.len() > 5 {
        return None;
    }
    for (i, name) in backends.iter().enumerate() {
        if !matches!(name.as_str()?, "cpu" | "cuda" | "metal" | "rocm" | "vulkan")
            || backends[..i].contains(name)
        {
            return None;
        }
    }
    Some(json!({"version":version, "revision":revision, "backends":backends}))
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
        "dispatch":field("dispatch"),
        "embedded_engine":embedded_build(&values["embedded_engine"])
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
    fn embedded_engine_is_reported_only_by_the_latest_live_heartbeat() {
        let build = json!({"version":"1.7.118","revision":"06eb52c54a61","backends":["cpu","vulkan"],"args":"private"});
        for bad in [json!([]), json!(["cpu", "cpu"]), json!(["private"])] {
            let mut malformed = build.clone();
            malformed["backends"] = bad;
            assert!(embedded_build(&malformed).is_none());
        }
        let mut malformed = build.clone();
        malformed["version"] = json!("1.7.private");
        assert!(embedded_build(&malformed).is_none());
        malformed = build.clone();
        malformed["revision"] = json!("invalid/path");
        assert!(embedded_build(&malformed).unwrap()["revision"].is_null());
        let now = Utc::now();
        let mut row = json!({"execution":{"workflowId":"host","runId":"host"},
            "type":{"name":"fleet.worker"},"taskQueue":"fleet",
            "status":"ACTIVITY_TASK_STATE_STARTED","lastHeartbeatTime":now,
            "input":{"embedded_engine":build}, "details":{"embedded_engine":build}});
        let current = |row: &Value| view("host", row, now).unwrap()["embedded_engine"].clone();
        assert_eq!(current(&row)["backends"], json!(["cpu", "vulkan"]));
        assert_eq!(current(&row)["version"], "1.7.118");
        assert!(!current(&row).to_string().contains("private"));
        row["lastHeartbeatDetails"] = json!({"busy":false});
        assert!(current(&row).is_null());
        row["lastHeartbeatDetails"] = json!({"embedded_engine":build});
        row["lastHeartbeatTime"] = json!(now - chrono::Duration::seconds(91));
        assert!(current(&row).is_null());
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
