//! One request for clients that cannot keep a stdio session open.
use super::Args;
use anyhow::{ensure, Context, Result};
use hanzo_mcp::{Config, MCPServer};
use std::io::{self, Read, Write};

pub(super) async fn run(tool: &str, args: &Args) -> Result<()> {
    // Read arguments via stdin to keep secrets out of process listings.
    const LIMIT: u64 = 8 * 1024 * 1024;
    let mut bytes = Vec::new();
    io::stdin().lock().take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "tool input exceeds 8 MiB");
    let input: serde_json::Value =
        serde_json::from_slice(&bytes).context("expected one JSON object on stdin")?;
    ensure!(input.is_object(), "arguments must be a JSON object");
    let config = if args.config.exists() {
        Config::from_file(&args.config)?
    } else {
        Config::default()
    };
    let mut server = MCPServer::new(config, args.port)?;
    for root in &args.project_dir {
        server.allow_root(root.clone());
    }
    if !args.tools.is_empty() {
        server.only(&args.tools).await?;
    }
    let result = server.call_once(tool, input).await?;
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &result)?;
    writeln!(out)?;
    out.flush()?;
    if result["isError"] == true {
        std::process::exit(1);
    }
    Ok(())
}
