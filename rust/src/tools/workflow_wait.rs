//! Single-job event barrier for the managed research queue.
//!
//! The stream wakes a tenant-scoped read. Event data is never treated as
//! authority to run work, and no event payload leaves this process.
use super::{queue_view, ResearchTool};
use anyhow::{ensure, Context, Result};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::{timeout_at, Instant};

const MAX_FRAME: usize = 256 * 1024;
const TERMINAL: [&str; 4] = ["COMPLETED", "FAILED", "CANCELED", "TIMED_OUT"];

#[derive(Default)]
struct WatchFrame {
    line: Vec<u8>,
    event: String,
    payload: Vec<u8>,
    bytes: usize,
}

impl WatchFrame {
    fn feed(&mut self, bytes: &[u8], id: &str, run: &str) -> Result<bool> {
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
                if matches!(
                    self.event.as_str(),
                    "activity.completed"
                        | "activity.failed"
                        | "activity.canceled"
                        | "activity.timed_out"
                ) {
                    if let Ok(msg) = serde_json::from_slice::<Value>(&self.payload) {
                        wake |= msg["kind"] == self.event
                            && msg["namespace"] == "gpu-jobs"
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
                self.api
                    .workflow_events(budget + Duration::from_secs(1), id, pinned.as_deref()),
            )
            .await;
            let opened = Instant::now();
            let mut decoder = WatchFrame::default();
            let mut stream = Some(stream);
            let mut connected = None;
            loop {
                let row = timeout_at(
                    deadline,
                    self.on_job(Method::GET, id, pinned.as_deref(), "", None, &[]),
                )
                .await
                .context("deadline while reading job state")??;
                reads += 1;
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
                if let Some(open) = stream.take() {
                    connected = Some(open.context("workflow stream did not open")??);
                }
                let feed = connected.as_mut().context("no event stream")?;
                let lost = loop {
                    match timeout_at(deadline, feed.chunk()).await {
                        Err(_) => {
                            return Ok(json!({"terminal":false,"source":"deadline",
                            "reads":reads,"reconnections":tries,"id":id,"run_id":r}))
                        }
                        Ok(Err(_)) | Ok(Ok(None)) => break true,
                        Ok(Ok(Some(b))) => {
                            if decoder.feed(&b, id, r)? {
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
            assert!(!parser.feed(raw.as_bytes(), "job", "attempt").unwrap());
        }
        for b in &EVENT.as_bytes()[..EVENT.len() - 1] {
            assert!(!parser.feed(&[*b], "job", "attempt").unwrap());
        }
        assert!(parser.feed(b"\n", "job", "attempt").unwrap());
        assert!(parser
            .feed(&vec![b'a'; MAX_FRAME + 1], "job", "attempt")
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
}
