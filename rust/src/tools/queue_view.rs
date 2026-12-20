//! Views over the fleet queue's activities (`research` action=queue).
//!
//! The engine returns a job with its command twice, lists oldest first, and lists
//! every worker that ever registered. These functions project that into what an
//! agent needs. Job summaries and host filtering mirror the CLI. Live
//! worker evidence is projected separately in `worker_view`.

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::{json, Map, Value};

const STATE_PREFIX: &str = "ACTIVITY_TASK_STATE_";

pub fn status_of(a: &Value) -> &str {
    let s = a.get("status").and_then(Value::as_str).unwrap_or("");
    s.strip_prefix(STATE_PREFIX).unwrap_or(s)
}

pub fn id_of(a: &Value) -> &str {
    a["execution"]["workflowId"].as_str().unwrap_or("")
}

fn time_of(a: &Value, key: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(a.get(key)?.as_str()?)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

// Positive timeout from the Tasks API. Consume the entire Go duration so
// a partial or malformed contract cannot turn into a liveness verdict.
fn heartbeat_window(raw: &str) -> Option<Duration> {
    if raw.len() > 128 {
        return None;
    }
    let mut rest = raw.strip_prefix('+').unwrap_or(raw);
    let mut nanos = 0i64;
    while !rest.is_empty() {
        let idx = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let amount: f64 = rest[..idx].parse().ok()?;
        let suffix = &rest[idx..];
        let (unit, scale) = [
            ("h", 3.6e12),
            ("ms", 1e6),
            ("m", 6e10),
            ("s", 1e9),
            ("us", 1e3),
            ("µs", 1e3),
            ("μs", 1e3),
            ("ns", 1.0),
        ]
        .into_iter()
        .find(|(unit, _)| suffix.starts_with(unit))?;
        let part = amount * scale;
        if part >= i64::MAX as f64 {
            return None;
        }
        nanos = nanos.checked_add(part as i64)?;
        rest = &suffix[unit.len()..];
    }
    (nanos > 0).then(|| Duration::nanoseconds(nanos))
}

// Advisory only. The raw workflow state still controls filters and waits.
fn stall_reason(a: &Value, now: DateTime<Utc>) -> Option<&'static str> {
    if !matches!(status_of(a), "STARTED" | "RUNNING") {
        return None;
    }
    if a["leaseExpiry"].as_str().is_some_and(|s| !s.is_empty()) {
        return (now > time_of(a, "leaseExpiry")?).then_some("lease_expired");
    }
    let last = time_of(a, "lastHeartbeatTime")?;
    let ttl = heartbeat_window(a["heartbeatTimeout"].as_str()?)?;
    (now > last.checked_add_signed(ttl)?).then_some("heartbeat_overdue")
}

/// A span as a person reads it: `45s`, `12m`, `5h`, `3d`.
pub fn span(d: Duration) -> String {
    let s = d.num_seconds().max(0);
    match s {
        0..=119 => format!("{s}s"),
        120..=7199 => format!("{}m", s / 60),
        7200..=172_799 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

fn clip(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &flat[..i]),
        None => flat,
    }
}

/// What matters about one job. The command appears only with `full`, and then
/// once; a job nobody has touched says how long it has waited.
pub fn summary(a: &Value, now: DateTime<Utc>, full: bool) -> Value {
    let mut m = Map::new();
    let mut put = |k: &str, v: Option<Value>| {
        if let Some(v) = v.filter(|v| !v.is_null() && v != "") {
            m.insert(k.into(), v);
        }
    };
    let status = status_of(a).to_string();
    let result = &a["result"];
    let first = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| result.get(*k).filter(|v| !v.is_null()))
    };
    put("id", Some(json!(id_of(a))));
    put("runId", a["execution"]["runId"].as_str().map(|s| json!(s)));
    put("status", Some(json!(status)));
    put("stallReason", stall_reason(a, now).map(|s| json!(s)));
    put("lastHeartbeatTime", a.get("lastHeartbeatTime").cloned());
    put("heartbeatTimeout", a.get("heartbeatTimeout").cloned());
    put("leaseExpiry", a.get("leaseExpiry").cloned());
    put("type", a["type"]["name"].as_str().map(|s| json!(s)));
    put("queue", a["taskQueue"].as_str().map(|s| json!(s)));
    put("worker", a["identity"].as_str().map(|s| json!(s)));
    put(
        "attempt",
        a["attempt"]
            .as_u64()
            .map(|n| match a["maximumAttempts"].as_u64() {
                Some(max) => json!(format!("{n}/{max}")),
                None => json!(n.to_string()),
            }),
    );
    put("deferCount", a.get("deferCount").cloned());
    put("lastBusyReason", a.get("lastBusyReason").cloned());
    put("notBefore", a.get("notBefore").cloned());
    put(
        "failureCause",
        a["failureCause"]
            .as_str()
            .map(|s| json!(if full { s.to_string() } else { clip(s, 400) })),
    );
    put("startTime", a.get("startTime").cloned());
    put("closeTime", a.get("closeTime").cloned());
    let dur = first(&["duration_ms", "durationMs"])
        .and_then(Value::as_f64)
        .map(|ms| Duration::milliseconds(ms as i64))
        .or_else(|| Some(time_of(a, "closeTime")? - time_of(a, "startTime")?));
    put("duration", dur.map(|d| json!(span(d))));
    put("exitCode", first(&["exit_code", "exitCode"]).cloned());
    let refs: Vec<Value> = result["artifacts"]
        .as_array()
        .map(|v| {
            v.iter()
                .filter_map(|x| x.get("ref").or_else(|| x.get("sha256")).cloned())
                .collect()
        })
        .unwrap_or_default();
    if !refs.is_empty() {
        put("artifacts", Some(Value::Array(refs)));
    }
    // A retry (attempt 2 on, or a recorded failure) has been offered already.
    let untouched = a["attempt"].as_u64().unwrap_or(1) <= 1 && a.get("failureCause").is_none();
    if status == "SCHEDULED" && a.get("lastBusyReason").is_none() && untouched {
        let waiting = match time_of(a, "startTime") {
            Some(t) => format!("not yet offered to a worker (age {})", span(now - t)),
            None => "not yet offered to a worker".to_string(),
        };
        put("waiting", Some(json!(waiting)));
    }
    if full {
        put("command", a["input"]["command"].as_str().map(|s| json!(s)));
    }
    Value::Object(m)
}

#[derive(Debug, Default)]
pub struct Filter {
    pub status: Option<String>,
    pub study: Option<String>,
    pub queue: Option<String>,
    pub target: Option<String>,
    pub since: Option<DateTime<Utc>>,
}

/// `30m`, `2h`, `7d`, `90s` before `now`, or an absolute RFC 3339 time or date.
pub fn parse_since(raw: &str, now: DateTime<Utc>) -> Result<DateTime<Utc>, String> {
    let raw = raw.trim();
    if let Some((n, unit)) = raw.split_at_checked(raw.len().saturating_sub(1)) {
        if let (Ok(n), Some(secs)) = (
            n.parse::<i64>(),
            match unit {
                "s" => Some(1),
                "m" => Some(60),
                "h" => Some(3600),
                "d" => Some(86_400),
                _ => None,
            },
        ) {
            return Ok(now - Duration::seconds(n * secs));
        }
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(raw) {
        return Ok(t.with_timezone(&Utc));
    }
    if let Ok(d) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Ok(d.and_hms_opt(0, 0, 0).expect("midnight").and_utc());
    }
    Err(format!(
        "since takes a span like 30m, 2h, 7d or a date like 2026-12-01 (got {raw:?})"
    ))
}

fn norm_status(s: &str) -> String {
    let u = s.trim().to_ascii_uppercase();
    let u = u.strip_prefix(STATE_PREFIX).unwrap_or(&u);
    match u {
        "CANCELLED" => "CANCELED".into(),
        other => other.into(),
    }
}

pub(super) fn slug(raw: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in raw.trim().chars() {
        if ch == '.' {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if (ch == '-' || ch == '_') && !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "machine".into()
    } else {
        out
    }
}

fn bare(q: &str) -> &str {
    q.strip_prefix("queue:").unwrap_or(q)
}

/// A target may be one worker or an explicit org.worker pair. The
/// organisation component alone must never match an unrelated worker.
fn queue_target(queue: &str) -> Option<&str> {
    if let Some(path) = queue
        .strip_prefix("gpu:")
        .or_else(|| queue.strip_prefix("hanzod:"))
    {
        let id = path
            .strip_suffix(".high")
            .or_else(|| path.strip_suffix(".low"))
            .unwrap_or(path);
        return (!id.is_empty() && !id.contains('.')).then_some(id);
    }
    let (path, class) = bare(queue).rsplit_once('.')?;
    if !matches!(class, "p1" | "p2" | "p3" | "p4") {
        return None;
    }
    let mut parts = path.split('.');
    parts.next().filter(|s| !s.is_empty())?;
    if parts.next().is_some_and(str::is_empty) || parts.next().is_some() {
        return None;
    }
    Some(path)
}

fn matches(a: &Value, f: &Filter) -> bool {
    let queue = a["taskQueue"].as_str().unwrap_or("");
    f.status
        .as_ref()
        .is_none_or(|s| norm_status(s) == status_of(a))
        && f.study
            .as_ref()
            .is_none_or(|s| a["input"]["study_id"].as_str() == Some(s))
        && f.queue.as_ref().is_none_or(|q| bare(queue) == bare(q))
        && f.target.as_ref().is_none_or(|t| {
            let target = queue_target(queue).or_else(|| a["input"]["target_machine"].as_str());
            target.is_some_and(|path| {
                let target = if t.contains('.') {
                    path
                } else {
                    path.rsplit('.').next().unwrap_or_default()
                };
                target.eq_ignore_ascii_case(t)
            })
        })
        && f.since
            .is_none_or(|s| time_of(a, "startTime").is_some_and(|t| t >= s))
}

/// The matching jobs, newest first, at most `limit`.
pub fn select<'a>(acts: &'a [Value], f: &Filter, limit: usize) -> Vec<&'a Value> {
    let mut rows: Vec<&Value> = acts.iter().filter(|a| matches(a, f)).collect();
    rows.sort_by(|a, b| {
        let key = |x: &Value| {
            (
                x["startTime"].as_str().unwrap_or("").to_string(),
                id_of(x).to_string(),
            )
        };
        key(b).cmp(&key(a))
    });
    rows.truncate(limit);
    rows
}

/// The `(workflowId, runId)` of a job named by either, preferring a live run.
pub fn resolve_run(acts: &[Value], id: &str) -> Option<(String, String)> {
    let pair = |a: &Value| {
        Some((
            a["execution"]["workflowId"].as_str()?.to_string(),
            a["execution"]["runId"].as_str()?.to_string(),
        ))
    };
    let by_wf = || acts.iter().filter(|a| id_of(a) == id);
    let live = by_wf().find(|a| {
        let s = status_of(a);
        !["COMPLETED", "FAILED", "CANCEL", "TERMINATED", "TIMED_OUT"]
            .iter()
            .any(|t| s.contains(t))
    });
    live.or_else(|| by_wf().next())
        .or_else(|| {
            acts.iter()
                .find(|a| a["execution"]["runId"].as_str() == Some(id))
        })
        .and_then(pair)
}

const MAX_ARTIFACT_PATHS: usize = 16;

/// Workspace-relative file paths the worker uploads as artifacts: at most 16
/// strings, none absolute, none with a `..` segment.
pub fn artifact_paths(raw: &Value) -> Result<Vec<String>, String> {
    let items = raw
        .as_array()
        .ok_or("artifact_paths must be an array of strings")?;
    if items.len() > MAX_ARTIFACT_PATHS {
        return Err(format!(
            "artifact_paths takes at most {MAX_ARTIFACT_PATHS} entries (got {})",
            items.len()
        ));
    }
    items
        .iter()
        .map(|v| {
            let p = v
                .as_str()
                .ok_or("artifact_paths must be an array of strings")?
                .trim();
            let drive = p.as_bytes().get(1) == Some(&b':') && p.as_bytes()[0].is_ascii_alphabetic();
            if p.is_empty() || p.contains('\0') {
                return Err("artifact path cannot be empty".to_string());
            }
            if p.starts_with('/') || p.starts_with('\\') || drive {
                return Err(format!(
                    "artifact path {p:?} must be relative to the job workspace, not absolute"
                ));
            }
            if p.split(['/', '\\']).any(|seg| seg == "..") {
                return Err(format!("artifact path {p:?} must not contain `..`"));
            }
            Ok(p.to_string())
        })
        .collect()
}

pub fn entries(page: &Value) -> Vec<Value> {
    page.get("activities")
        .and_then(Value::as_array)
        .or_else(|| page.as_array())
        .cloned()
        .unwrap_or_default()
}

pub fn next_cursor(page: &Value) -> Option<String> {
    page.get("nextCursor")
        .or_else(|| page.get("next_cursor"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn a_stalled_job_remains_started_until_the_engine_resolves_it() {
        let mut row = act("j", "STARTED", "gpu:node-a", "2026-12-15T02:00:00Z");
        row["lastHeartbeatTime"] = json!("2026-12-15T02:02:03Z");
        row["heartbeatTimeout"] = json!("60s");
        let view = summary(&row, now(), false);
        assert_eq!(view["stallReason"], "heartbeat_overdue");
        assert_eq!(view["status"], "STARTED");
        assert_eq!(view["lastHeartbeatTime"], row["lastHeartbeatTime"]);
        row["leaseExpiry"] = json!("2026-12-19T09:00:01Z");
        assert_eq!(stall_reason(&row, now()), None);
        row["leaseExpiry"] = json!("2026-12-19T08:59:59Z");
        assert_eq!(stall_reason(&row, now()), Some("lease_expired"));
        row["status"] = json!("ACTIVITY_TASK_STATE_COMPLETED");
        assert_eq!(stall_reason(&row, now()), None);
        assert_eq!(
            heartbeat_window("2m0.5s"),
            Some(Duration::milliseconds(120500))
        );
        for bad in ["", "0s", "1", "1s!", "-2s", "1.2.3s", "123456789000000h"] {
            assert_eq!(heartbeat_window(bad), None, "{bad}");
        }
    }

    fn now() -> DateTime<Utc> {
        t("2026-12-19T09:00:00Z")
    }

    fn act(id: &str, state: &str, queue: &str, start: &str) -> Value {
        json!({
            "attempt": 1,
            "execution": {"workflowId": id, "runId": id},
            "status": format!("{STATE_PREFIX}{state}"),
            "taskQueue": queue,
            "startTime": start,
            "type": {"name": "hanzod.run"},
            "input": {"command": "SECRET-COMMAND", "study_id": "st-1"},
        })
    }

    #[test]
    fn summary_has_no_command_unless_full_and_then_once() {
        let mut a = act("j1", "COMPLETED", "queue:host-a.p3", "2026-12-19T08:00:00Z");
        a["closeTime"] = json!("2026-12-19T08:01:34Z");
        a["identity"] = json!("host-a");
        a["maximumAttempts"] = json!(2);
        a["result"] = json!({
            "command": "SECRET-COMMAND", "exit_code": 0, "duration_ms": 94797,
            "artifacts": [{"ref": "sha256:aa"}],
        });
        let s = summary(&a, now(), false);
        assert_eq!(s["status"], "COMPLETED");
        assert_eq!(s["worker"], "host-a");
        assert_eq!(s["attempt"], "1/2");
        assert_eq!(s["exitCode"], 0);
        assert_eq!(s["duration"], "94s");
        assert_eq!(s["artifacts"], json!(["sha256:aa"]));
        assert!(!s.to_string().contains("SECRET-COMMAND"));
        assert!(s.get("waiting").is_none());
        assert_eq!(
            summary(&a, now(), true)
                .to_string()
                .matches("SECRET-COMMAND")
                .count(),
            1
        );
    }

    #[test]
    fn an_unoffered_job_says_how_long_it_has_waited() {
        let a = act("j1", "SCHEDULED", "queue:host-a.p4", "2026-12-19T08:48:00Z");
        assert_eq!(
            summary(&a, now(), false)["waiting"],
            "not yet offered to a worker (age 12m)"
        );
        let mut b = a.clone();
        b["lastBusyReason"] = json!("local_gpu_lock_held");
        b["deferCount"] = json!(3);
        let s = summary(&b, now(), false);
        assert!(s.get("waiting").is_none());
        assert_eq!(s["lastBusyReason"], "local_gpu_lock_held");
        assert_eq!(s["deferCount"], 3);
        let mut r = a.clone();
        r["attempt"] = json!(2);
        r["failureCause"] = json!("worker lost");
        assert!(summary(&r, now(), false).get("waiting").is_none());
    }

    #[test]
    fn select_is_newest_first_and_filters() {
        let acts = vec![
            act("a-old", "FAILED", "queue:host-a.p3", "2026-12-01T00:00:00Z"),
            act(
                "b-new",
                "SCHEDULED",
                "queue:host-a.p4",
                "2026-12-19T08:50:00Z",
            ),
            act(
                "c-mid",
                "COMPLETED",
                "queue:org.host-b.p3",
                "2026-12-18T00:00:00Z",
            ),
            act("d-any", "COMPLETED", "queue:any.p3", "2026-12-17T00:00:00Z"),
        ];
        let ids = |r: Vec<&Value>| r.iter().map(|x| id_of(x).to_string()).collect::<Vec<_>>();
        assert_eq!(
            ids(select(&acts, &Filter::default(), 20)),
            ["b-new", "c-mid", "d-any", "a-old"]
        );
        assert_eq!(
            ids(select(&acts, &Filter::default(), 2)),
            ["b-new", "c-mid"]
        );
        let f = Filter {
            status: Some("cancelled".into()),
            ..Default::default()
        };
        assert!(select(&acts, &f, 20).is_empty());
        let f = Filter {
            status: Some("completed".into()),
            ..Default::default()
        };
        assert_eq!(ids(select(&acts, &f, 20)), ["c-mid", "d-any"]);
        let f = Filter {
            target: Some("host-b".into()),
            ..Default::default()
        };
        assert_eq!(ids(select(&acts, &f, 20)), ["c-mid"]);
        let f = Filter {
            queue: Some("any.p3".into()),
            ..Default::default()
        };
        assert_eq!(ids(select(&acts, &f, 20)), ["d-any"]);
        let f = Filter {
            since: Some(parse_since("2d", now()).unwrap()),
            ..Default::default()
        };
        assert_eq!(ids(select(&acts, &f, 20)), ["b-new", "c-mid"]);
        let f = Filter {
            study: Some("nope".into()),
            ..Default::default()
        };
        assert!(select(&acts, &f, 20).is_empty());
    }

    #[test]
    fn artifact_paths_are_relative_and_at_most_sixteen() {
        assert_eq!(
            artifact_paths(&json!(["out/result.json", " logs/run.txt "])).unwrap(),
            ["out/result.json", "logs/run.txt"]
        );
        for bad in [
            "/etc/passwd",
            "../x",
            "a/../../x",
            "a\\..\\b",
            "C:\\x",
            "\\\\h\\s",
            "",
            " ",
        ] {
            assert!(artifact_paths(&json!([bad])).is_err(), "{bad:?}");
        }
        assert!(artifact_paths(&json!([1])).is_err());
        assert!(artifact_paths(&json!("out/a")).is_err());
        let many = |n: usize| json!((0..n).map(|i| format!("f{i}")).collect::<Vec<_>>());
        assert!(artifact_paths(&many(16)).is_ok());
        assert!(artifact_paths(&many(17))
            .unwrap_err()
            .contains("at most 16"));
    }

    #[test]
    fn since_takes_spans_and_dates() {
        assert_eq!(
            parse_since("90s", now()).unwrap(),
            t("2026-12-19T08:58:30Z")
        );
        assert_eq!(parse_since("7d", now()).unwrap(), t("2026-12-12T09:00:00Z"));
        assert_eq!(
            parse_since("2026-12-01", now()).unwrap(),
            t("2026-12-01T00:00:00Z")
        );
        assert!(parse_since("soon", now()).is_err());
        assert!(parse_since("", now()).is_err());
    }

    #[test]
    fn resolve_prefers_a_live_run_then_a_run_id() {
        let mut done = act("j1", "COMPLETED", "q", "2026-12-01T00:00:00Z");
        done["execution"]["runId"] = json!("r-old");
        let mut live = act("j1", "STARTED", "q", "2026-12-02T00:00:00Z");
        live["execution"]["runId"] = json!("r-live");
        let acts = vec![done, live];
        assert_eq!(
            resolve_run(&acts, "j1"),
            Some(("j1".into(), "r-live".into()))
        );
        assert_eq!(
            resolve_run(&acts, "r-old"),
            Some(("j1".into(), "r-old".into()))
        );
        assert_eq!(resolve_run(&acts, "nope"), None);
    }
}
