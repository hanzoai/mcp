//! Event barriers for managed jobs and individual fleet workers.
//!
//! The stream wakes a tenant-scoped read. Event data is never treated as
//! authority to run work, and no event payload leaves this process.
use super::{queue_view, worker_view, ResearchTool};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::{timeout_at, Instant};

const MAX_FRAME: usize = 256 * 1024;
const TERMINAL: [&str; 4] = ["COMPLETED", "FAILED", "CANCELED", "TIMED_OUT"];

#[derive(Clone, Copy)]
enum Watch {
    Job { full: bool },
    Worker { after: Option<DateTime<Utc>> },
}

impl Watch {
    fn namespace(self) -> &'static str {
        match self {
            Self::Job { .. } => "gpu-jobs",
            Self::Worker { .. } => "fleet",
        }
    }

    fn matches(self, kind: &str) -> bool {
        match self {
            Self::Job { .. } => matches!(
                kind,
                "activity.completed"
                    | "activity.failed"
                    | "activity.canceled"
                    | "activity.timed_out"
            ),
            Self::Worker { .. } => matches!(
                kind,
                "activity.heartbeat" | "activity.scheduled" | "activity.started"
            ),
        }
    }
}

#[derive(Default)]
struct WatchFrame {
    line: Vec<u8>,
    event: String,
    payload: Vec<u8>,
    bytes: usize,
}

impl WatchFrame {
    fn feed(&mut self, bytes: &[u8], watch: Watch, id: &str, run: &str) -> Result<bool> {
        let mut wake = false;
        for b in bytes {
            self.bytes += 1;
            ensure!(self.bytes <= MAX_FRAME, "oversized workflow event");
            if *b != b'\n' {
                self.line.push(*b);
                continue;
            }
            if self.line.last() == Some(&b'\r') {
                self.line.pop();
            }
            if self.line.is_empty() {
                if watch.matches(&self.event) {
                    if let Ok(msg) = serde_json::from_slice::<Value>(&self.payload) {
                        wake |= msg["kind"] == self.event
                            && msg["namespace"] == watch.namespace()
                            && msg["workflow_id"] == id
                            && msg["run_id"] == run;
                    }
                }
                self.event.clear();
                self.payload.clear();
                self.bytes = 0;
            } else if let Some(v) = self.line.strip_prefix(b"event:") {
                self.event = std::str::from_utf8(v).unwrap_or_default().trim().to_owned();
            } else if let Some(v) = self.line.strip_prefix(b"data:") {
                if !self.payload.is_empty() {
                    self.payload.push(b'\n');
                }
                self.payload
                    .extend_from_slice(v.strip_prefix(b" ").unwrap_or(v));
            }
            self.line.clear();
        }
        Ok(wake)
    }
}

// A proxy can enforce a maximum connection lifetime. Bound consecutive
// failed opens, not the lifetime of a healthy long-running experiment.
fn disconnect_streak(previous: u32, uptime: Duration) -> u32 {
    if uptime >= Duration::from_secs(30) {
        0
    } else {
        previous.saturating_add(1)
    }
}

fn terminal(value: &Value) -> Result<bool> {
    let status = value["status"].as_str().context("activity has no status")?;
    Ok(TERMINAL.contains(&status.trim_start_matches("ACTIVITY_TASK_STATE_")))
}

impl ResearchTool {
    pub(super) async fn wait_job(
        &self,
        id: &str,
        run_id: Option<&str>,
        seconds: u64,
        full: bool,
    ) -> Result<Value> {
        self.wait_scoped(Watch::Job { full }, id, run_id, seconds)
            .await
    }

    pub(super) async fn worker_snapshot(&self, id: &str) -> Result<Option<Value>> {
        let path = format!("/v1/workflow/namespaces/fleet/activities/{id}/{id}");
        let row = self.api.call(Method::GET, &path, None, &[]).await?;
        Ok(worker_view::view(id, &row.body, chrono::Utc::now()))
    }

    pub(super) async fn wait_worker(
        &self,
        id: &str,
        seconds: u64,
        after: Option<DateTime<Utc>>,
    ) -> Result<Value> {
        self.wait_scoped(Watch::Worker { after }, id, Some(id), seconds)
            .await
    }

    async fn wait_scoped(
        &self,
        watch: Watch,
        id: &str,
        run_id: Option<&str>,
        seconds: u64,
    ) -> Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        let mut tries = 0;
        let mut rapid_disconnects = 0;
        let mut reads = 0;
        let mut source = "subscribed";
        let mut pinned = run_id.map(str::to_owned);
        loop {
            let budget = deadline.saturating_duration_since(Instant::now());
            ensure!(!budget.is_zero(), "workflow wait expired");
            // Establish the subscription BEFORE inspecting state. Events that
            // race the first GET will be buffered on the socket.
            let stream = tokio::time::timeout(
                budget.min(Duration::from_secs(8)),
                self.api.workflow_events(
                    budget + Duration::from_secs(1),
                    watch.namespace(),
                    id,
                    pinned.as_deref(),
                ),
            )
            .await;
            let opened = Instant::now();
            let mut decoder = WatchFrame::default();
            let mut stream = Some(stream);
            let mut connected = None;
            loop {
                reads += 1;
                let last_worker = match watch {
                    Watch::Worker { after } => {
                        let view = timeout_at(deadline, self.worker_snapshot(id))
                            .await
                            .context("deadline while reading worker state")??
                            .context("fleet.worker identity mismatch")?;
                        let current = view["last_heartbeat"]
                            .as_str()
                            .and_then(|t| t.parse::<DateTime<Utc>>().ok());
                        if view["heartbeat_fresh"] == true && current > after {
                            // A snapshot alone can establish presence. A wait also
                            // promises an authenticated workflow event subscription.
                            if let Some(open) = stream.take() {
                                open.context("workflow stream did not open")??;
                            }
                            return Ok(
                                json!({"matched":true, "heartbeat_fresh":true, "source":source, "reads":reads,
                                "reconnections":tries, "worker":view}),
                            );
                        }
                        view
                    }
                    Watch::Job { full } => {
                        let row = timeout_at(
                            deadline,
                            self.on_job(Method::GET, id, pinned.as_deref(), "", None, &[]),
                        )
                        .await
                        .context("deadline while reading job state")??;
                        let w = row["execution"]["workflowId"]
                            .as_str()
                            .context("no workflow id")?;
                        let r = row["execution"]["runId"].as_str().context("no run id")?;
                        ensure!(
                            w == id && !r.is_empty() && pinned.as_deref().map_or(true, |x| x == r),
                            "workflow identity mismatch"
                        );
                        pinned = Some(r.to_owned());
                        if terminal(&row)? {
                            let view = if full {
                                row
                            } else {
                                queue_view::summary(&row, chrono::Utc::now(), false)
                            };
                            return Ok(json!({"terminal":true,"source":source,"reads":reads,
                        "reconnections":tries,"activity":view}));
                        }

                        Value::Null
                    }
                };
                let r = pinned.as_deref().context("no workflow run id")?;
                if let Some(open) = stream.take() {
                    connected = Some(open.context("workflow stream did not open")??);
                }
                let feed = connected.as_mut().context("no event stream")?;
                let lost = loop {
                    match timeout_at(deadline, feed.chunk()).await {
                        Err(_) => {
                            if matches!(watch, Watch::Worker { .. }) {
                                // No later authoritative read occurred. Do not
                                // present old busy/connection fields as current.
                                let last_heartbeat = &last_worker["last_heartbeat"];
                                let fresh = last_worker["heartbeat_fresh"] == true
                                    && last_heartbeat
                                        .as_str()
                                        .and_then(|s| s.parse::<DateTime<Utc>>().ok())
                                        .is_some_and(|t| worker_view::is_fresh(t, Utc::now()));
                                return Ok(
                                    json!({"matched":false,"heartbeat_fresh":fresh,"source":"deadline",
                                    "reads":reads,"reconnections":tries,"id":id,
                                    "activity_state":last_worker["activity_state"],
                                    "last_heartbeat":last_heartbeat}),
                                );
                            }
                            return Ok(json!({"terminal":false,"source":"deadline",
                            "reads":reads,"reconnections":tries,"id":id,"run_id":r}));
                        }
                        Ok(Err(_)) | Ok(Ok(None)) => break true,
                        Ok(Ok(Some(b))) => {
                            if decoder.feed(&b, watch, id, r)? {
                                break false;
                            }
                        }
                    }
                };
                if lost {
                    break;
                }
                source = "event";
            }
            tries += 1;
            rapid_disconnects = disconnect_streak(rapid_disconnects, opened.elapsed());
            ensure!(
                rapid_disconnects <= 3,
                "workflow event stream disconnected repeatedly"
            );
            // Back off on transport failure only. A healthy idle stream
            // causes no additional requests.
            timeout_at(
                deadline,
                tokio::time::sleep(Duration::from_millis(250 << rapid_disconnects)),
            )
            .await
            .context("workflow stream lost at deadline")?;
            source = "reconnected";
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hanzo_api::HanzoApi;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    const EVENT:&str = "event: activity.completed\r\ndata: {\"kind\":\"activity.completed\",\"namespace\":\"gpu-jobs\",\"workflow_id\":\"job\",\"run_id\":\"attempt\"}\r\n\r\n";

    #[test]
    fn long_lived_connections_do_not_spend_the_failure_budget() {
        let mut count = 0;
        for _ in 0..20 {
            count = disconnect_streak(count, Duration::from_secs(90));
            assert_eq!(count, 0);
        }
        for n in 1..=4 {
            count = disconnect_streak(count, Duration::from_millis(100));
            assert_eq!(count, n);
        }
        assert_eq!(disconnect_streak(count, Duration::from_secs(31)), 0);
    }

    #[test]
    fn matches_only_complete_scoped_frames() {
        let mut parser = WatchFrame::default();
        for raw in [
            EVENT.replace("job\"", "other\""),
            EVENT.replace("attempt", "other"),
            EVENT.replace("gpu-jobs", "unrelated"),
            EVENT.replace("completed", "deferred"),
            EVENT.replace("completed", "timedout"), // lease expired, work requeued
            "event: activity.failed\ndata: broken\n\n".to_string(),
            ": ping\n\n".to_string(),
        ] {
            assert!(!parser
                .feed(raw.as_bytes(), Watch::Job { full: false }, "job", "attempt")
                .unwrap());
        }
        for b in &EVENT.as_bytes()[..EVENT.len() - 1] {
            assert!(!parser
                .feed(&[*b], Watch::Job { full: false }, "job", "attempt")
                .unwrap());
        }
        assert!(parser
            .feed(b"\n", Watch::Job { full: false }, "job", "attempt")
            .unwrap());
        assert!(parser
            .feed(
                &vec![b'a'; MAX_FRAME + 1],
                Watch::Job { full: false },
                "job",
                "attempt"
            )
            .is_err());
    }

    async fn request(l: &TcpListener, path: &str) -> TcpStream {
        let (mut sock, _) = l.accept().await.unwrap();
        let mut b = Vec::new();
        while !b.ends_with(b"\r\n\r\n") {
            b.push(sock.read_u8().await.unwrap());
            assert!(b.len() < 16384);
        }
        let h = String::from_utf8(b).unwrap();
        if path == "events" {
            assert!(h.starts_with("GET /v1/workflow/events?namespace=gpu-jobs&view=signals&workflow_id=job&run_id=attempt "));
        } else {
            assert!(h.starts_with(&format!("GET /v1/workflow/{path} ")));
        }
        assert!(h
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-test"));
        sock
    }

    async fn feed(l: &TcpListener) -> TcpStream {
        let mut s = request(l, "events").await;
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n: hello\n\n").await.unwrap();
        s
    }

    async fn describe(l: &TcpListener, state: &str) {
        let mut s = request(l, "namespaces/gpu-jobs/activities/job/attempt").await;
        let body=json!({"status":format!("ACTIVITY_TASK_STATE_{state}"),"execution":{"workflowId":"job","runId":"attempt"}}).to_string();
        s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).as_bytes()).await.unwrap();
    }

    async fn pair() -> (ResearchTool, TcpListener) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = HanzoApi::with(
            format!("http://{}", l.local_addr().unwrap()),
            Some("sk-test".into()),
            None,
            None,
        );
        (ResearchTool::with_api(api), l)
    }

    #[tokio::test]
    async fn buffered_duplicates_yield_one_authoritative_decision() {
        let (m, l) = pair().await;
        let server = tokio::spawn(async move {
            let mut push = feed(&l).await;
            push.write_all(EVENT.repeat(2).as_bytes()).await.unwrap();
            describe(&l, "STARTED").await;
            describe(&l, "FAILED").await;
        });
        let r = m.wait_job("job", Some("attempt"), 4, true).await.unwrap();
        server.await.unwrap();
        assert_eq!(r["reads"], 2);
        assert_eq!(r["source"], "event");
        assert_eq!(r["activity"]["status"], "ACTIVITY_TASK_STATE_FAILED");
    }

    #[tokio::test]
    async fn reconcile_after_disconnect_without_event_replay() {
        let (m, l) = pair().await;
        let server = tokio::spawn(async move {
            let push = feed(&l).await;
            describe(&l, "STARTED").await;
            drop(push);
            let _push = feed(&l).await;
            describe(&l, "COMPLETED").await;
        });
        let r = m.wait_job("job", Some("attempt"), 5, true).await.unwrap();
        server.await.unwrap();
        assert_eq!(r["reconnections"], 1);
        assert_eq!(r["reads"], 2);
        assert_eq!(r["source"], "reconnected");
        assert_eq!(r["activity"]["status"], "ACTIVITY_TASK_STATE_COMPLETED");
    }

    #[tokio::test]
    async fn idle_stream_has_no_refresh_ticks() {
        let (m, l) = pair().await;
        let server = tokio::spawn(async move {
            let mut push = feed(&l).await;
            describe(&l, "STARTED").await;
            push.write_all(EVENT.replace("attempt", "different").as_bytes())
                .await
                .unwrap();
            assert!(
                tokio::time::timeout(Duration::from_millis(1250), l.accept())
                    .await
                    .is_err()
            );
        });
        let r = m.wait_job("job", Some("attempt"), 1, true).await.unwrap();
        server.await.unwrap();
        assert_eq!(r["reads"], 1);
        assert_eq!(r["terminal"], false);
        assert_eq!(r["source"], "deadline");
    }
    const HEARTBEAT: &str = "event: activity.heartbeat\r\ndata: {\"kind\":\"activity.heartbeat\",\"namespace\":\"fleet\",\"workflow_id\":\"node-a\",\"run_id\":\"node-a\"}\r\n\r\n";

    async fn worker_events(l: &TcpListener) -> TcpStream {
        let mut sock = request(
            l,
            "events?namespace=fleet&view=signals&workflow_id=node-a&run_id=node-a",
        )
        .await;
        sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: hi\n\n").await.unwrap();
        sock
    }

    async fn worker_row(l: &TcpListener, id: &str, age: i64) {
        worker_row_state(l, id, age, "ACTIVITY_TASK_STATE_SCHEDULED").await;
    }

    async fn worker_row_state(l: &TcpListener, id: &str, age: i64, status: &str) {
        let mut sock = request(l, "namespaces/fleet/activities/node-a/node-a").await;
        let beat = chrono::Utc::now() - chrono::Duration::seconds(age);
        let body = json!({"execution":{"workflowId":id,"runId":id},
            "taskQueue":"fleet","type":{"name":"fleet.worker"},"lastHeartbeatTime":beat,"status":status,
            "lastHeartbeatDetails":{"busy":true,"sse_connected":false,"token":"sensitive"}})
        .to_string();
        sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).as_bytes()).await.unwrap();
    }

    #[tokio::test]
    async fn worker_wakes_on_exact_heartbeat_but_reads_authoritative_state() {
        let (m, l) = pair().await;
        let server = tokio::spawn(async move {
            let mut push = worker_events(&l).await;
            push.write_all(HEARTBEAT.as_bytes()).await.unwrap();
            worker_row(&l, "node-a", 100).await;
            // A stale event must not grant freshness.
            worker_row(&l, "node-a", 150).await;
            push.write_all(HEARTBEAT.as_bytes()).await.unwrap();
            worker_row(&l, "node-a", 1).await;
        });
        let r = m.wait_worker("node-a", 5, None).await.unwrap();
        server.await.unwrap();
        assert_eq!(r["heartbeat_fresh"], true);
        assert_eq!(r["worker"]["busy"], true);
        assert_eq!(r["worker"]["sse_connected"], false);
        assert_eq!(r["source"], "event");
        assert_eq!(r["reads"], 3);
        assert!(!r.to_string().contains("sensitive"));
    }

    #[tokio::test]
    async fn closed_worker_cannot_satisfy_a_wait_or_look_fresh_at_deadline() {
        let (m, l) = pair().await;
        let server = tokio::spawn(async move {
            let _push = worker_events(&l).await;
            worker_row_state(&l, "node-a", 1, "ACTIVITY_TASK_STATE_CANCELED").await;
            assert!(
                tokio::time::timeout(Duration::from_millis(1250), l.accept())
                    .await
                    .is_err()
            );
        });
        let r = m.wait_worker("node-a", 1, None).await.unwrap();
        server.await.unwrap();
        assert_eq!(r["heartbeat_fresh"], false);
        assert_eq!(r["activity_state"], "closed");
        assert_eq!(r["matched"], false);
        assert_eq!(r["source"], "deadline");
        assert_eq!(r["reads"], 1);
        assert!(r.get("worker").is_none());
    }

    #[tokio::test]
    async fn stale_worker_ignores_other_signals_and_never_polls() {
        let (m, l) = pair().await;
        let server = tokio::spawn(async move {
            let mut push = worker_events(&l).await;
            worker_row(&l, "node-a", 100).await;
            for noise in [
                HEARTBEAT.replace("fleet", "gpu-jobs"),
                HEARTBEAT.replace("node-a", "node-b"),
                HEARTBEAT.replace("run_id\":\"node-a", "run_id\":\"other"),
                HEARTBEAT.replace("heartbeat", "completed"),
                HEARTBEAT.replace("kind\":\"activity.heartbeat", "kind\":\"activity.started"),
                ": heartbeat\n\n".into(),
            ] {
                push.write_all(noise.as_bytes()).await.unwrap();
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(1250), l.accept())
                    .await
                    .is_err()
            );
        });
        let r = m.wait_worker("node-a", 1, None).await.unwrap();
        server.await.unwrap();
        assert_eq!(r["heartbeat_fresh"], false);
        assert_eq!(r["source"], "deadline");
        assert_eq!(r["reads"], 1);
        assert!(r["last_heartbeat"].is_string());
        assert!(r.get("worker").is_none());
    }

    #[tokio::test]
    async fn worker_refuses_another_identity_even_if_fresh() {
        let (m, l) = pair().await;
        let server = tokio::spawn(async move {
            let _s = worker_events(&l).await;
            worker_row(&l, "other", 0).await;
        });
        let e = m.wait_worker("node-a", 3, None).await.unwrap_err();
        server.await.unwrap();
        assert!(e.to_string().contains("identity mismatch"));
    }

    #[tokio::test]
    async fn reconnect_catches_a_heartbeat_lost_during_a_gap() {
        let (m, l) = pair().await;
        let server = tokio::spawn(async move {
            let s = worker_events(&l).await;
            worker_row(&l, "node-a", 110).await;
            drop(s);
            let _s = worker_events(&l).await;
            worker_row(&l, "node-a", 1).await;
        });
        let r = m.wait_worker("node-a", 4, None).await.unwrap();
        server.await.unwrap();
        assert_eq!(r["source"], "reconnected");
        assert_eq!(r["heartbeat_fresh"], true);
        assert_eq!(r["reads"], 2);
    }
    #[tokio::test]
    async fn next_heartbeat_ignores_a_fresh_snapshot_from_before_subscription() {
        let (m, l) = pair().await;
        let after = Utc::now() - chrono::Duration::seconds(8);
        let server = tokio::spawn(async move {
            let mut push = worker_events(&l).await;
            worker_row(&l, "node-a", 15).await;
            push.write_all(HEARTBEAT.as_bytes()).await.unwrap();
            worker_row(&l, "node-a", 1).await;
        });
        let r = m.wait_worker("node-a", 4, Some(after)).await.unwrap();
        server.await.unwrap();
        assert_eq!(r["matched"], true);
        assert_eq!(r["source"], "event");
        assert_eq!(r["reads"], 2);
    }
}
