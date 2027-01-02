//! `who`: the sessions of one organization that are here, as `schema/who.json` defines it. Each
//! keeps its own card on the bus (`msg_tool`); this reads them.

use super::msg_tool::{envelope, line, seat, sign_in, who, Peer, Refusal};
use crate::{MCPTool, ToolResult};
use anyhow::Result;
use serde_json::{json, Value};
use std::sync::OnceLock;

const SCHEMA: &str = include_str!("../../schema/who.json");

fn schema() -> &'static Value {
    static DEFINITION: OnceLock<Value> = OnceLock::new();
    DEFINITION.get_or_init(|| serde_json::from_str(SCHEMA).expect("schema/who.json is JSON"))
}

async fn act() -> Result<Value, Refusal> {
    let me = seat().join().await?;
    Ok(json!({ "self": me, "who": who().await? }))
}

/// `hanzo-mcp who`: a line for each session: id, program, computer, folder, jobs, last heard from.
pub async fn shell() -> Result<String, Refusal> {
    sign_in().await?;
    let row = |p: &Peer| line(&[&p.id, &p.kind, &p.host, &p.cwd, &p.jobs.join(","), &p.seen]);
    Ok(who().await?.iter().map(row).collect())
}

#[derive(Default)]
pub struct WhoTool;

impl WhoTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait::async_trait]
impl MCPTool for WhoTool {
    fn name(&self) -> &str {
        "who"
    }

    fn description(&self) -> &str {
        schema()["description"].as_str().unwrap_or("")
    }

    fn parameters(&self) -> Value {
        schema()["inputSchema"].clone()
    }

    async fn execute(&self, _params: Value) -> Result<ToolResult> {
        Ok(ToolResult::ok(envelope("who", act().await)))
    }
}
