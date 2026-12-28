//! `status`, `history`, `ask`, `goals`, `stop`, `answer` and the terminals: passed to whoever has the seat on this
//! login's router.

use super::{ComputerToolArgs, UiAction};
use crate::zap;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};
use std::time::Duration;

fn arguments(args: &ComputerToolArgs) -> Value {
    let mut out = Map::new();
    for (key, value) in [
        ("text", args.text.clone().map(Value::from)),
        ("goal", args.goal.clone()),
        ("step", args.step.map(Value::from)),
        ("allow", args.allow.map(Value::from)),
        ("limit", args.limit.map(Value::from)),
        ("id", args.id.clone().map(Value::from)),
        ("program", args.program.clone().map(Value::from)),
        ("folder", args.folder.clone().map(Value::from)),
        ("enter", args.enter.map(Value::from)),
        ("question", args.question.clone().map(Value::from)),
        ("lines", args.lines.map(Value::from)),
    ] {
        if let Some(value) = value {
            out.insert(key.into(), value);
        }
    }
    if args.machine.as_deref() == Some("all") {
        out.insert("machine".into(), Value::from("all"));
    }
    Value::Object(out)
}

/// The holder's data, or its reason.
fn opened(answer: &str) -> Result<Value> {
    let mut answer: Value = serde_json::from_str(answer)?;
    if answer["ok"] != json!(true) {
        bail!(
            "{}",
            answer["error"]
                .as_str()
                .unwrap_or("the seat did not answer")
        );
    }
    Ok(answer["data"].take())
}

pub(super) async fn forward(action: &UiAction, args: &ComputerToolArgs) -> Result<Value> {
    let action = match action {
        UiAction::Status => "status",
        UiAction::History => "history",
        UiAction::Ask => "ask",
        UiAction::Goals => "goals",
        UiAction::Stop => "stop",
        UiAction::Terminals => "terminals",
        UiAction::Read => "read",
        UiAction::Send => "send",
        UiAction::Start => "start",
        _ => "answer",
    };
    let nodes = zap::seat().nodes(Duration::from_secs(2)).await?;
    let holder = nodes
        .into_iter()
        .map(|n| n.id)
        .find(|id| id.starts_with("desktop/") && id.ends_with("/computer"))
        .ok_or_else(|| anyhow!("nothing has this computer's seat; open the Hanzo desktop app"))?;
    let params = [("args".to_string(), arguments(args).to_string())];
    opened(&zap::route(&holder, action, &params, Duration::from_secs(30)).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_was_given_is_passed_and_refusals_are_errors() {
        let args = ComputerToolArgs {
            goal: Some(json!("3")),
            text: Some("go on".into()),
            ..Default::default()
        };
        assert_eq!(arguments(&args), json!({"goal": "3", "text": "go on"}));
        let ok = opened(r#"{"ok":true,"data":{"goal":4},"error":null}"#).expect("data");
        assert_eq!(ok, json!({"goal": 4}));
        let no = opened(r#"{"ok":false,"data":null,"error":"there is no goal 9"}"#);
        assert_eq!(no.expect_err("refused").to_string(), "there is no goal 9");
    }
}
