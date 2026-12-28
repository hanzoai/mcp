//! A notification with buttons, from `org.freedesktop.Notifications`.

use super::{Answer, Reply};
use futures_util::StreamExt;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;
use zbus::zvariant::Value;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// No answer in this long is a no.
const WAIT: Duration = Duration::from_secs(60);

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

async fn put(
    bus: Option<String>,
    title: String,
    body: String,
    always: bool,
    wait: Duration,
    shown: &Sender<Result<(), String>>,
) -> zbus::Result<Answer> {
    let connection = match bus {
        Some(address) => {
            zbus::connection::Builder::address(address.as_str())?
                .build()
                .await?
        }
        None => zbus::Connection::session().await?,
    };
    let proxy = zbus::Proxy::new(&connection, NAME, PATH, NAME).await?;
    let can: Vec<String> = proxy.call("GetCapabilities", &()).await?;
    if !can.iter().any(|c| c == "actions") {
        return Err(zbus::Error::Failure(
            "its notifications have no buttons".into(),
        ));
    }
    let body = if can.iter().any(|c| c == "body-markup") {
        escape(&body)
    } else {
        body
    };
    // Signals count only from the process that owns the service's name, and are
    // listened for before the question is shown.
    let mut signals = proxy.receive_all_signals().await?;
    let mut actions = vec!["no", "Don't allow", "once", "Allow once"];
    if always {
        actions.extend(["always", "Always allow"]);
    }
    let hints: HashMap<&str, Value<'_>> = HashMap::from([("urgency", Value::U8(2))]);
    let wait_ms = i32::try_from(wait.as_millis()).unwrap_or(i32::MAX);
    let id: u32 = proxy
        .call(
            "Notify",
            &(
                "Hanzo",
                0u32,
                "",
                title.as_str(),
                body.as_str(),
                actions,
                hints,
                wait_ms,
            ),
        )
        .await?;
    let _ = shown.send(Ok(()));
    let said = async {
        while let Some(signal) = signals.next().await {
            let header = signal.header();
            let Some(member) = header.member() else {
                continue;
            };
            let data = signal.body();
            match member.as_str() {
                "ActionInvoked" => {
                    let (of, key): (u32, String) = data.deserialize()?;
                    if of != id {
                        continue;
                    }
                    return Ok(match key.as_str() {
                        "once" => Answer::Once,
                        "always" if always => Answer::Always,
                        _ => Answer::No,
                    });
                }
                "NotificationClosed" => {
                    let (of, _): (u32, u32) = data.deserialize()?;
                    if of == id {
                        return Ok(Answer::Silence);
                    }
                }
                _ => {}
            }
        }
        Ok::<_, zbus::Error>(Answer::Silence)
    };
    let late = async {
        async_io::Timer::after(wait).await;
        Ok(Answer::Silence)
    };
    let answer = futures_util::future::select(std::pin::pin!(said), std::pin::pin!(late))
        .await
        .factor_first()
        .0;
    let _: zbus::Result<()> = proxy.call("CloseNotification", &(id)).await;
    answer
}

pub(super) fn ask(
    bus: Option<String>,
    title: String,
    body: String,
    always: bool,
    reply: Reply,
) -> Result<(), String> {
    ask_for(bus, title, body, always, WAIT, reply)
}

pub(super) fn ask_for(
    bus: Option<String>,
    title: String,
    body: String,
    always: bool,
    wait: Duration,
    reply: Reply,
) -> Result<(), String> {
    let (shown, up) = channel();
    std::thread::Builder::new()
        .name("ask".into())
        .spawn(move || {
            match async_io::block_on(put(bus, title, body, always, wait, &shown)) {
                Ok(answer) => reply.send(answer),
                Err(e) => {
                    // Before it was shown this is why; afterwards it is a no.
                    if shown.send(Err(e.to_string())).is_err() {
                        reply.send(Answer::Silence);
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    up.recv_timeout(Duration::from_secs(5))
        .unwrap_or_else(|_| Err("the desktop did not take the question".into()))
        .map_err(|e| format!("the question cannot be shown here: {e}"))
}
