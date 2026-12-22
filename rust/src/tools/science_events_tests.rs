use super::super::ResearchTool;
use super::*;
use crate::MCPTool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn args() -> Value {
    json!({"action":"events", "id":"bench-7", "namespace":"gpu-jobs", "run_id":"r2", "wait_ms":2500})
}

fn signal(kind: &str) -> String {
    format!(
        "event: {kind}\ndata: {}\n\n",
        json!({
            "kind":kind, "workflow_id":"bench-7", "run_id":"r2", "namespace":"gpu-jobs",
            "data":{"input":{"command":"PRIVATE"},"lease":"PRIVATE","result":"秘密"}
        })
    )
}

fn activity(status: &str) -> String {
    json!({"execution":{"workflowId":"bench-7","runId":"r2"},
        "status":format!("ACTIVITY_TASK_STATE_{status}"),"leaseToken":"PRIVATE",
        "input":{"command":"PRIVATE"},"result":"PRIVATE"})
    .to_string()
}

#[test]
fn accepts_exact_job_scope_only() {
    let t = Target::parse(json!({"action":"events","id":"a"})).unwrap();
    assert_eq!(t.run, "a");
    assert_eq!(t.path, "/v1/flow/namespaces/runs/activities/a/a");
    assert_eq!(t.wait, Duration::from_secs(25));
    for (key, x) in [
        ("id", json!("")),
        ("id", json!("a?b")),
        ("run_id", json!("../a")),
        ("run_id", json!("..")),
        ("namespace", json!("other")),
        ("id", json!("a".repeat(257))),
        ("wait_ms", json!(0)),
        ("wait_ms", json!(43200001)),
        ("wait_ms", json!(-1)),
        ("wait_ms", json!(0.5)),
        ("full", json!(true)),
        ("url", json!("http://invalid")),
        ("runId", json!("other")),
        ("subaction", json!("submit")),
    ] {
        let mut a = args();
        a[key] = x;
        assert!(Target::parse(a).is_err(), "{key}");
    }
    let verbs = ResearchTool::schema()["inputSchema"]["properties"]["action"]["enum"].clone();
    let verbs = verbs.as_array().unwrap();
    assert!(verbs.contains(&json!("events")));
    assert!(!verbs.contains(&json!("watch")));
}

#[test]
fn utf8_multiline_and_line_endings_split_at_every_byte() {
    let t = Target::parse(args()).unwrap();
    for eol in ["\r", "\n", "\r\n"] {
        let v = format!("\u{feff}: ready\n\nid: x\nretry: 1\nevent: activity.completed\ndata: {{\"kind\":\"activity.completed\",\ndata: \"workflow_id\":\"bench-7\",\"run_id\":\"r2\",\"namespace\":\"gpu-jobs\",\"data\":\"秘密\"}}\n\n").replace('\n',eol);
        for i in 0..=v.len() {
            let mut f = Frames::default();
            assert!(
                f.wake(&v.as_bytes()[..i], &t).unwrap() || f.wake(&v.as_bytes()[i..], &t).unwrap(),
                "{i}"
            );
        }
        let mut f = Frames::default();
        for b in v.as_bytes()[..v.len() - eol.len()].chunks(1) {
            assert!(!f.wake(b, &t).unwrap());
        }
        assert!(f.wake(eol.as_bytes(), &t).unwrap());
    }
}

#[test]
fn no_cross_run_cross_namespace_retry_or_workflow_wake() {
    let t = Target::parse(args()).unwrap();
    let mut f = Frames::default();
    let done = signal("activity.completed");
    for frame in [
        done.replace("gpu-jobs", "runs"),
        done.replace("r2", "r1"),
        done.replace("bench-7", "bench-71"),
        done.replace("run_id", "unscoped"),
        signal("activity.timedout"),
        signal("activity.retrying"),
        signal("activity.started"),
        signal("workflow.completed"),
        signal("activity.deferred"),
        signal("activity.scheduled"),
    ] {
        assert!(!f.wake(frame.as_bytes(), &t).unwrap());
    }
    assert!(f.wake(signal("activity.canceled").as_bytes(), &t).unwrap());
}

#[test]
fn malformed_unknown_or_oversize_cannot_confirm() {
    let t = Target::parse(args()).unwrap();
    let s = signal("activity.completed");
    for bad in [
        b"data: \xff\n\n".as_slice(),
        b"data: {\n\n",
        s.replacen("activity.completed", "activity.failed", 1)
            .as_bytes(),
        s.replace("\"run_id\":", "\"run_id\":\"r1\",\"run_id\":")
            .as_bytes(),
        &vec![b'x'; MAX_BODY + 1],
        &b":\n".repeat(MAX_BODY / 2 + 1),
    ] {
        assert_eq!(Frames::default().wake(bad, &t), Err(PROTOCOL));
    }
    assert!(!Frames::default().wake(s.trim_end().as_bytes(), &t).unwrap());
    assert!(Frames::default()
        .wake(format!("{s}data: !!\n\n").as_bytes(), &t)
        .unwrap());
}

async fn receive(listener: &TcpListener, path: &str, mime: &str) -> TcpStream {
    let (mut sock, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .expect("missing request")
        .unwrap();
    let mut buf = Vec::new();
    while !buf.ends_with(b"\r\n\r\n") {
        buf.push(sock.read_u8().await.unwrap());
        assert!(buf.len() < 8192);
    }
    let line = String::from_utf8(buf).unwrap();
    assert_eq!(line.lines().next().unwrap(), format!("GET {path} HTTP/1.1"));
    let lower = line.to_ascii_lowercase();
    assert!(lower.contains("authorization: bearer test-token\r\n"));
    assert!(lower.contains(&format!("accept: {mime}\r\n")));
    assert!(!lower.contains("last-event-id"));
    sock
}

async fn feed(listener: &TcpListener) -> TcpStream {
    receive(
        listener,
        "/v1/flow/events?namespace=gpu-jobs&workflow_id=bench-7&run_id=r2&view=signals",
        "text/event-stream",
    )
    .await
}

async fn send_status(listener: &TcpListener, row: &str) {
    let mut sock = receive(
        listener,
        "/v1/workflow/namespaces/gpu-jobs/activities/bench-7/r2",
        "application/json",
    )
    .await;
    sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{row}",row.len()).as_bytes()).await.unwrap();
}

const OPEN: &[u8]=b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n: hanzo-tasks event stream\n\n";

async fn fixture() -> (ResearchTool, TcpListener) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = HanzoApi::with(
        format!("http://{}", l.local_addr().unwrap()),
        Some("test-token".to_owned()),
        None,
        None,
    );
    (ResearchTool::with_api(api), l)
}

async fn call(tool: &ResearchTool, args: Value) -> Value {
    let row = tool.execute(args).await.unwrap().content;
    assert!(!row.to_string().contains("PRIVATE"));
    assert!(!row.to_string().contains("秘密"));
    assert_eq!(row["meta"]["action"], "events");
    row
}

#[tokio::test]
async fn follows_one_stream_and_confirmed_read_even_if_event_arrives_early() {
    let (tool, l) = fixture().await;
    let server = async {
        let mut s = feed(&l).await;
        s.write_all(OPEN).await.unwrap();
        for frame in [
            signal("activity.retrying"),
            signal("activity.timedout"),
            signal("activity.completed").replace("r2", "r1"),
            signal("activity.completed"),
        ] {
            s.write_all(frame.as_bytes()).await.unwrap();
        }
        send_status(&l, &activity("STARTED")).await;
        send_status(&l, &activity("COMPLETED")).await;
    };
    let (row, _) = tokio::join!(call(&tool, args()), server);
    assert_eq!(
        row["data"],
        json!({"namespace":"gpu-jobs","id":"bench-7","run_id":"r2","terminal":true,"status":"COMPLETED","source":"event_confirmed"})
    );
}

#[tokio::test]
async fn already_terminal_closes_without_waiting_for_an_event() {
    for status in ["CANCELED", "FAILED", "COMPLETED"] {
        let (tool, l) = fixture().await;
        let server = async {
            let mut s = feed(&l).await;
            s.write_all(OPEN).await.unwrap();
            send_status(&l, &activity(status)).await;
            assert_eq!(s.read(&mut [0]).await.unwrap(), 0);
        };
        let (row, _) = tokio::join!(call(&tool, args()), server);
        assert_eq!(row["data"]["source"], "initial");
        assert_eq!(row["data"]["status"], status);
    }
}

#[tokio::test]
async fn only_standalone_activity_is_authoritative() {
    for (record, expected) in [
        (activity("SCHEDULED"), "UNCONFIRMED_EVENT"),
        (activity("FAILED").replace("r2", "r1"), "INVALID_ACTIVITY"),
        (
            activity("FAILED").replace("bench-7", "other"),
            "INVALID_ACTIVITY",
        ),
        (
            activity("COMPLETED")
                .replace("\"execution\":", "\"namespace\":\"runs\",\"execution\":"),
            "INVALID_ACTIVITY",
        ),
        (activity("PRIVATE"), "INVALID_ACTIVITY"),
    ] {
        let (tool, l) = fixture().await;
        let server = async {
            let mut s = feed(&l).await;
            s.write_all(OPEN).await.unwrap();
            send_status(&l, &activity("STARTED")).await;
            s.write_all(signal("activity.failed").as_bytes())
                .await
                .unwrap();
            send_status(&l, &record).await;
        };
        let (row, _) = tokio::join!(call(&tool, args()), server);
        assert_eq!(row["error"]["code"], expected);
    }
}

#[tokio::test]
async fn closed_or_truncated_stream_is_unknown_no_reconnect() {
    let (tool, l) = fixture().await;
    let server = async {
        let mut s = feed(&l).await;
        s.write_all(OPEN).await.unwrap();
        send_status(&l, &activity("SCHEDULED")).await;
        s.write_all(signal("activity.completed").trim_end().as_bytes())
            .await
            .unwrap();
    };
    let (row, _) = tokio::join!(call(&tool, args()), server);
    assert_eq!(row["error"]["code"], "STREAM_GAP");
}

#[tokio::test]
async fn rejects_redirect_auth_error_and_non_sse_without_reading_the_body() {
    for (status, code) in [
        ("307 Redirect", "UPSTREAM"),
        ("401 Unauthorized", "ACCESS_DENIED"),
        ("403 Forbidden", "ACCESS_DENIED"),
        ("404 Missing", "NOT_FOUND"),
        ("200 OK", "BAD_CONTENT_TYPE"),
    ] {
        let (tool, l) = fixture().await;
        let server = async {
            let mut s = feed(&l).await;
            s.write_all(format!("HTTP/1.1 {status}\r\nLocation: /PRIVATE\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nPRIVATE").as_bytes()).await.unwrap();
        };
        let (row, _) = tokio::join!(call(&tool, args()), server);
        assert_eq!(row["error"]["code"], code);
    }
}

#[tokio::test]
async fn deadlines_cover_open_body_and_silent_stream_without_status_polling() {
    for stall in ["header", "body", "feed"] {
        let (tool, l) = fixture().await;
        let server = async {
            let mut s = feed(&l).await;
            if stall != "header" {
                s.write_all(OPEN).await.unwrap();
                if stall == "body" {
                    let mut r = receive(
                        &l,
                        "/v1/workflow/namespaces/gpu-jobs/activities/bench-7/r2",
                        "application/json",
                    )
                    .await;
                    r.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 300\r\n\r\n{").await.unwrap();
                    assert_eq!(r.read(&mut [0]).await.unwrap(), 0);
                    return;
                }
                send_status(&l, &activity("STARTED")).await;
                s.write_all(b": heartbeat\n\n").await.unwrap();
            }
            tokio::select! {
                extra=l.accept()=>panic!("unexpected extra request {extra:?}"),
                closed=s.read_u8()=>assert!(closed.is_err())
            }
        };
        let mut a = args();
        a["wait_ms"] = json!(220);
        let (row, _) = tokio::join!(call(&tool, a), server);
        assert_eq!(row["error"]["code"], "WAIT_TIMEOUT");
        assert_eq!(
            row["meta"]["phase"],
            match stall {
                "header" => "subscribe",
                "body" => "initial",
                _ => "listening",
            }
        );
        if stall == "feed" {
            assert_eq!(row["meta"]["last_observed"], "STARTED");
        } else {
            assert!(row["meta"].get("last_observed").is_none());
        }
    }
}
