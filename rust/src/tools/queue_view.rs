//! Views over `/v1/flow/namespaces/runs/activities` (`research` action=jobs, and action=status for one run).
//!
//! The engine orders pages by workflow and run id, regardless of time. These
//! functions project that into what an agent needs: a compact summary and the newest
//! runs first. Mirrors `src/tools/research-queue.ts` and `hanzo science jobs` in
//! the CLI.

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::{json, Map, Value};

const STATE_PREFIX: &str = "ACTIVITY_TASK_STATE_";

pub fn status_of(a: &Value) -> &str {
    let s = a.get("status").and_then(Value::as_str).unwrap_or("");
    s.strip_prefix(STATE_PREFIX).unwrap_or(s)
}

pub fn id_of(a: &Value) -> &str {
    [&a["execution"]["workflowId"], &a["activityId"], &a["id"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|id| !id.trim().is_empty())
        .unwrap_or("")
}

fn time_of(a: &Value, key: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(a.get(key)?.as_str()?)
        .ok()
        .map(|t| t.with_timezone(&Utc))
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
    put("status", Some(json!(status)));
    put(
        "runId",
        a["execution"]
            .get("runId")
            .or_else(|| a.get("runId"))
            .cloned(),
    );
    if matches!(status.as_str(), "STARTED" | "RUNNING") {
        put("lastHeartbeatTime", a.get("lastHeartbeatTime").cloned());
        put("leaseExpiry", a.get("leaseExpiry").cloned());
        if time_of(a, "leaseExpiry").is_some_and(|expiry| now > expiry) {
            put("stallReason", Some(json!("lease_expired")));
        }
    }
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
    if status == "SCHEDULED"
        && a.get("lastBusyReason").is_none()
        && untouched
        && a["identity"].as_str().is_none_or(str::is_empty)
        && a["deferCount"].as_u64().unwrap_or(0) == 0
        && a.get("lastHeartbeatTime").is_none()
    {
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
            if let Some(start) = n
                .checked_mul(secs)
                .and_then(Duration::try_seconds)
                .and_then(|delta| now.checked_sub_signed(delta))
            {
                return Ok(start);
            }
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
        "RUNNING" => "STARTED".into(),
        "QUEUED" => "SCHEDULED".into(),
        other => other.into(),
    }
}

/// A device id as a worker polls it: `dev_` or `src_` and 32 hex digits.
fn is_device_id(raw: &str) -> bool {
    raw.get(..4)
        .is_some_and(|p| p.eq_ignore_ascii_case("dev_") || p.eq_ignore_ascii_case("src_"))
        && raw.len() == 36
        && raw[4..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// True when `raw` names a machine by something other than `any` or a device id.
pub fn needs_lookup(raw: &str) -> bool {
    !raw.eq_ignore_ascii_case("any") && !is_device_id(raw)
}

fn bare_name(n: &str) -> String {
    let n = n.trim().to_lowercase();
    n.strip_suffix(".local").map(str::to_string).unwrap_or(n)
}

/// The device id a machine name stands for. Matches the name exactly, ignoring case and a
/// `.local` suffix on either side. `any` and ids pass through untouched; no match or several is
/// an error, never a fallback to `any`. Mirrors `resolveMachine` in `src/tools/research-queue.ts`.
pub fn resolve_machine(raw: &str, devices: &[Value]) -> Result<String, String> {
    if !needs_lookup(raw) {
        return Ok(raw.to_string());
    }
    let want = bare_name(raw);
    let hits: Vec<&Value> = devices
        .iter()
        .filter(|d| d["name"].as_str().is_some_and(|n| bare_name(n) == want))
        .collect();
    let id = |d: &Value| d["id"].as_str().unwrap_or("").to_string();
    match hits.as_slice() {
        [one] => Ok(id(one)),
        [] => {
            let names: Vec<&str> = devices
                .iter()
                .filter_map(|d| d["name"].as_str())
                .filter(|n| !n.is_empty())
                .collect();
            let known = if names.is_empty() {
                "(none linked)".to_string()
            } else {
                names.join(", ")
            };
            Err(format!(
                "no machine named \"{raw}\"; known machines: {known}"
            ))
        }
        many => {
            let ids: Vec<String> = many.iter().map(|d| id(d)).collect();
            Err(format!(
                "machine \"{raw}\" matches more than one device: {}; pass one of these ids as target",
                ids.join(", ")
            ))
        }
    }
}

/// The `(machine, class)` of `queue:<machine>.pN`, where the machine is one word or `<word>.local`.
pub fn queue_machine(queue: &str) -> Option<(String, String)> {
    let (machine, class) = queue.strip_prefix("queue:")?.rsplit_once('.')?;
    let class = class.to_ascii_lowercase();
    let word = machine.strip_suffix(".local").unwrap_or(machine);
    (matches!(class.as_str(), "p1" | "p2" | "p3" | "p4") && !word.is_empty() && !word.contains('.'))
        .then(|| (machine.to_string(), class))
}

fn bare(q: &str) -> &str {
    q.strip_prefix("queue:").unwrap_or(q)
}

/// The worker is the last component before the priority. The organization and
/// a user-provided target in the input never override an actual queue.
fn queue_target(queue: &str) -> Option<&str> {
    if let Some(raw) = queue
        .strip_prefix("gpu:")
        .or_else(|| queue.strip_prefix("hanzod:"))
    {
        let id = raw
            .strip_suffix(".high")
            .or_else(|| raw.strip_suffix(".low"))
            .unwrap_or(raw);
        return (!id.is_empty() && !id.contains('.')).then_some(id);
    }
    let (path, class) = bare(queue).rsplit_once('.')?;
    if path.contains(':') {
        return None;
    }
    if !matches!(class, "p1" | "p2" | "p3" | "p4") {
        return None;
    }
    let mut parts = path.split('.');
    let first = parts.next().filter(|s| !s.is_empty())?;
    let target = parts.next().unwrap_or(first);
    (!target.is_empty() && parts.next().is_none()).then_some(target)
}

fn matches(a: &Value, f: &Filter) -> bool {
    let queue = a["taskQueue"].as_str().unwrap_or("");
    f.status
        .as_ref()
        .is_none_or(|s| norm_status(s) == norm_status(status_of(a)))
        && f.study
            .as_ref()
            .is_none_or(|s| a["input"]["study_id"].as_str() == Some(s))
        && f.queue.as_ref().is_none_or(|q| bare(queue) == bare(q))
        && f.target.as_ref().is_none_or(|raw| {
            let worker = if queue.is_empty() {
                a["input"]["target_machine"]
                    .as_str()
                    .or_else(|| a["input"]["target"].as_str())
            } else {
                queue_target(queue)
            };
            worker.is_some_and(|worker| worker.eq_ignore_ascii_case(raw))
        })
        && f.since
            .is_none_or(|s| time_of(a, "startTime").is_some_and(|t| t >= s))
}

/// The matching jobs, newest first, at most `limit`.
pub fn select<'a>(acts: &'a [Value], f: &Filter, limit: usize) -> Vec<&'a Value> {
    let mut rows: Vec<&Value> = acts.iter().filter(|a| matches(a, f)).collect();
    rows.sort_by(|a, b| {
        time_of(b, "startTime")
            .cmp(&time_of(a, "startTime"))
            .then_with(|| id_of(b).cmp(id_of(a)))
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

/// Validate the activity contract before reducing a page. An error envelope
/// or unknown cursor must not silently become a complete empty list.
pub fn checked_page(page: &Value) -> anyhow::Result<Option<String>> {
    let rows = page
        .get("activities")
        .unwrap_or(page)
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing activities array"))?;
    anyhow::ensure!(
        rows.iter().all(|r| !id_of(r).is_empty()),
        "job missing identity"
    );
    anyhow::ensure!(
        ["nextPageToken", "next_page_token", "next"]
            .iter()
            .all(|k| { page.get(*k).is_none_or(|v| v.is_null() || v == "") })
            && page.get("truncated").is_none_or(|v| v == false)
            && page.get("hasMore").is_none_or(|v| v == false
                || ["nextCursor", "next_cursor"]
                    .iter()
                    .any(|k| page[*k].as_str().is_some_and(|s| !s.trim().is_empty()))),
        "unexpected queue continuation"
    );
    let mut cursor = None;
    for key in ["nextCursor", "next_cursor"] {
        if let Some(value) = page.get(key).filter(|v| !v.is_null()) {
            let c = value
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("invalid queue cursor"))?;
            if !c.is_empty() {
                anyhow::ensure!(
                    !c.trim().is_empty() && cursor.is_none_or(|other| other == c),
                    "ambiguous queue cursor"
                );
                cursor = Some(c);
            }
        }
    }
    Ok(cursor.map(str::to_owned))
}

/// Worker lease credentials belong to the worker even on a full read.
pub fn strip_lease(record: &mut Value) {
    if let Some(obj) = record.as_object_mut() {
        obj.remove("leaseToken");
        obj.remove("lease_token");
    }
}

/// Drop large command, output and credential fields before retaining the next
/// page. Keep only what the filters, summary and id resolver consume.
pub fn compact_page(mut page: Value) -> anyhow::Result<Vec<Value>> {
    let mut rows = if let Some(rows) = page.as_array_mut() {
        std::mem::take(rows)
    } else {
        std::mem::take(
            page["activities"]
                .as_array_mut()
                .ok_or_else(|| anyhow::anyhow!("missing activities array"))?,
        )
    };
    for row in &mut rows {
        if let Some(obj) = row.as_object_mut() {
            obj.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "id" | "execution"
                        | "activityId"
                        | "taskQueue"
                        | "identity"
                        | "type"
                        | "attempt"
                        | "maximumAttempts"
                        | "status"
                        | "lastBusyReason"
                        | "deferCount"
                        | "notBefore"
                        | "failureCause"
                        | "startTime"
                        | "closeTime"
                        | "runId"
                        | "leaseExpiry"
                        | "lastHeartbeatTime"
                        | "input"
                        | "result"
                )
            });
        }
        if let Some(input) = row.get_mut("input").and_then(Value::as_object_mut) {
            input.retain(|key, _| matches!(key.as_str(), "target" | "target_machine" | "study_id"));
        }
        if let Some(result) = row.get_mut("result").and_then(Value::as_object_mut) {
            result.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "duration_ms" | "durationMs" | "exit_code" | "exitCode" | "artifacts"
                )
            });
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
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
    fn expired_lease_is_advisory_and_never_grants_a_new_attempt() {
        let mut row = act(
            "expired",
            "STARTED",
            "queue:host-a.p4",
            "2026-12-19T08:48:00Z",
        );
        row["leaseExpiry"] = json!("2026-12-19T08:55:00Z");
        row["leaseToken"] = json!("private");
        row["execution"]["runId"] = json!("try-1");
        row["input"] = json!({"command":"private","study_id":"example"});
        let rows = compact_page(json!({"activities":[row]})).unwrap();
        let s = summary(&rows[0], now(), false);
        assert_eq!(s["status"], "STARTED");
        assert_eq!(s["stallReason"], "lease_expired");
        assert_eq!(s["runId"], "try-1");
        assert!(!rows[0].to_string().contains("private"));
        assert!(parse_since("999999999999999999d", now()).is_err());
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

    const DEV_A: &str = "dev_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const DEV_B: &str = "dev_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const SRC_C: &str = "src_cccccccccccccccccccccccccccccccc";

    fn devs() -> Vec<Value> {
        vec![
            json!({"name": "alpha", "id": DEV_A}),
            json!({"name": "Beta", "id": DEV_B}),
        ]
    }

    #[test]
    fn ids_and_any_pass_through_untouched() {
        for raw in ["any", "ANY", DEV_A, SRC_C] {
            assert!(!needs_lookup(raw));
            assert_eq!(resolve_machine(raw, &[]), Ok(raw.to_string()));
        }
        assert!(needs_lookup("alpha"));
        assert!(needs_lookup("dev_short"));
    }

    #[test]
    fn a_name_matches_exactly_ignoring_case_and_dot_local() {
        for raw in ["alpha", "ALPHA", "alpha.local"] {
            assert_eq!(resolve_machine(raw, &devs()), Ok(DEV_A.to_string()));
        }
        assert_eq!(
            resolve_machine("beta.LOCAL", &devs()),
            Ok(DEV_B.to_string())
        );
        let local = vec![json!({"name": "beta.local", "id": DEV_B})];
        assert_eq!(resolve_machine("beta", &local), Ok(DEV_B.to_string()));
        assert!(
            resolve_machine("alph", &devs()).is_err(),
            "a prefix is not a match"
        );
    }

    #[test]
    fn no_match_lists_the_known_names_and_never_falls_back() {
        let e = resolve_machine("gamma", &devs()).unwrap_err();
        assert!(e.contains("known machines: alpha, Beta"), "{e}");
        assert!(resolve_machine("gamma", &[])
            .unwrap_err()
            .contains("(none linked)"));
    }

    #[test]
    fn an_ambiguous_name_lists_the_candidate_ids() {
        let mut d = devs();
        d.push(json!({"name": "alpha.local", "id": SRC_C}));
        let e = resolve_machine("alpha", &d).unwrap_err();
        assert!(e.contains(&format!("{DEV_A}, {SRC_C}")), "{e}");
    }

    #[test]
    fn a_queue_names_its_machine_and_class() {
        assert_eq!(
            queue_machine("queue:alpha.p3"),
            Some(("alpha".into(), "p3".into()))
        );
        assert_eq!(
            queue_machine("queue:alpha.local.P1"),
            Some(("alpha.local".into(), "p1".into()))
        );
        assert_eq!(queue_machine("queue:org.alpha.p3"), None);
        assert_eq!(queue_machine("queue:alpha.p9"), None);
    }
}
