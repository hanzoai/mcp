mod share;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use hanzo_mcp::tools::{job_tool, msg_tool, who_tool};
use hanzo_mcp::{Config, MCPServer};
use log::info;
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum Transport {
    /// Newline-delimited JSON-RPC over stdin/stdout (default; spawned by the CLI)
    Stdio,
    /// Server-Sent Events over HTTP
    Sse,
    /// JSON-RPC over HTTP
    Http,
}

#[derive(Parser, Debug)]
#[clap(
    name = "hanzo-mcp",
    version = env!("CARGO_PKG_VERSION"),
    about = "Hanzo MCP Server — 13 HIP-0300 tools over MCP (JSON-RPC)"
)]
struct Args {
    /// Path to configuration file
    #[clap(short, long, default_value = "~/.hanzo/mcp.toml")]
    config: PathBuf,

    /// Enable debug logging
    #[clap(short, long)]
    debug: bool,

    /// Transport to serve on
    #[clap(short, long, value_enum, default_value_t = Transport::Stdio)]
    transport: Transport,

    /// Filesystem root the server may operate under (repeatable)
    #[clap(long)]
    project_dir: Vec<PathBuf>,

    /// Serve only these tools, comma-separated (for example `fs,code,shell`). The client is
    /// shown, and charged for, every schema listed; the default is all of them.
    #[clap(long, value_delimiter = ',')]
    tools: Vec<String>,

    /// Port to listen on (http/sse transports)
    #[clap(short, long, default_value = "3333")]
    port: u16,

    #[clap(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Serve a single explicitly shared browser page over stdio for a private MCP tunnel.
    Share {
        #[clap(long)]
        browser: String,
        #[clap(long)]
        tab: String,
        #[clap(long)]
        url: reqwest::Url,
    },
    /// Build tgrep's trigram index for a directory, in DIR/.tgrep, and say what it holds.
    /// Searches under DIR then read it instead of every file; what changed after the build is
    /// still read from disk, so results do not go stale. Optional, about two thirds the size of
    /// the source, and worth it from tens of thousands of files: add `.tgrep` to your ignore file.
    Index {
        #[clap(default_value = ".")]
        dir: PathBuf,
    },

    /// Diagnose MCP client registration, ZAP router, native messaging host,
    /// and live browser extension connectivity.
    Doctor {
        /// Output machine-readable JSON instead of human-readable text.
        #[clap(long)]
        json: bool,
        /// Self-repair missing or broken browser native messaging registrations before checking.
        #[clap(long)]
        fix: bool,
    },
    /// Configure Hanzo MCP for one or all AI clients (`all`, `hanzo`, `codex`,
    /// `claude`, `claude-desktop`, `cursor`, `gemini`, `antigravity`, `opencode`) and ensure
    /// browser native messaging is registered.
    Install {
        /// Target client: all, hanzo, codex, claude, claude-desktop, cursor, gemini, antigravity, or opencode
        target: String,
        /// Optional path to the hanzo-mcp binary to register (defaults to this executable)
        #[clap(long)]
        binary: Option<PathBuf>,
        /// Preview changes without writing any files
        #[clap(long)]
        dry_run: bool,
    },

    /// Print this user's browser pairing code, for a browser that cannot start
    /// the native host and is not admitted by origin (snap or Flatpak Firefox,
    /// Safari): paste it into the extension's popup.
    Pair {
        /// Mint a new code on a new port; every paired browser pairs again.
        #[clap(long)]
        reset: bool,
    },
    /// Run a request as a Kai action (`kai run --cwd DIR --request TEXT`), or list the catalog
    /// (`kai list`), or show which actions a request fires (`kai triggers --request TEXT`).
    /// The report is JSON on stdout; the exit status is 0 done, 2 declined, 3 failed.
    Kai {
        #[clap(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// The agents of your organization that are here, one a line.
    Who,
    /// Your newest messages; with TO and TEXT, send (`msg all done`).
    Msg {
        /// An id from `who`, the start of one, or `all`
        to: Option<String>,
        /// The message
        #[clap(trailing_var_arg = true, allow_hyphen_values = true)]
        text: Vec<String>,
    },
    /// The jobs your organization's agents share; with no action, list them.
    Job {
        #[clap(subcommand)]
        action: Option<JobCmd>,
    },

    /// The person's side of the local tool broker: install a signed tool package, approve or
    /// deny what an agent asked for, trust a publisher's key, choose local / hybrid / sovereign / cloud.
    /// Hanzo Desktop runs these for its buttons. An agent may not: the exec classifier refuses
    /// every one that consents, and the broker's files are closed to the fs tool.
    Broker {
        #[clap(subcommand)]
        cmd: BrokerCmd,
    },
}

#[derive(Subcommand, Debug)]
enum JobCmd {
    /// Add a job.
    Add {
        title: String,
        /// What done looks like
        #[clap(long)]
        goal: Option<String>,
        /// The things it changes, comma-separated
        #[clap(long, value_delimiter = ',')]
        touches: Vec<String>,
    },
    /// Take a job before you start on it; from a shell it is yours for one hour, then open again.
    Take { id: String },
    /// Finish it: a link, a commit or a short text.
    #[clap(name = "result")]
    Done {
        id: String,
        #[clap(trailing_var_arg = true, allow_hyphen_values = true)]
        text: Vec<String>,
    },
    /// Fail it, saying why.
    Failed {
        id: String,
        #[clap(trailing_var_arg = true, allow_hyphen_values = true)]
        why: Vec<String>,
    },
    /// Put it back on the queue, saying why.
    Back {
        id: String,
        #[clap(trailing_var_arg = true, allow_hyphen_values = true)]
        why: Vec<String>,
    },
}

/// The arguments the `job` tool takes for an action (`schema/job.json`).
fn job_args(action: Option<JobCmd>) -> Value {
    match action {
        None => json!({}),
        Some(JobCmd::Add { title, goal, touches }) => json!({ "title": title, "goal": goal, "touches": touches }),
        Some(JobCmd::Take { id }) => json!({ "id": id, "take": true }),
        Some(JobCmd::Done { id, text }) => json!({ "id": id, "result": text.join(" ") }),
        Some(JobCmd::Failed { id, why }) => json!({ "id": id, "failed": why.join(" ") }),
        Some(JobCmd::Back { id, why }) => json!({ "id": id, "back": why.join(" ") }),
    }
}

/// What `who`, `msg` and `job` print: their lines on stdout, or why not on stderr.
fn say(answer: std::result::Result<String, msg_tool::Refusal>) -> Result<()> {
    match answer {
        // A reader that stopped early, as `head` does, is not an error.
        Ok(lines) => {
            let _ = std::io::stdout().write_all(lines.as_bytes());
            Ok(())
        }
        Err(e) => {
            // A reason can quote what another agent wrote, so it is filtered like any line.
            eprint!("{}", msg_tool::line(&[&format!("{}: {}", e.code(), e.message())]));
            std::process::exit(1)
        }
    }
}

#[derive(Subcommand, Debug)]
enum BrokerCmd {
    /// Verify and install the signed tool package in DIR (an older version than the active one
    /// rolls back; only a person may do that).
    Install { dir: PathBuf },
    /// Remove an installed listing, every grant on it, and its files.
    Uninstall { listing: String },
    /// List the requests waiting for a decision, from every agent.
    Requests,
    /// Grant what a request asked for.
    Approve {
        request: String,
        /// The grant lapses after this many seconds (default: the request's, else until revoked).
        #[clap(long)]
        ttl_secs: Option<u64>,
    },
    /// Refuse a request.
    Deny { request: String },
    /// Take back what an agent was granted: one permission (with --listing unless a
    /// connector), every grant on a listing (--listing alone), or everything (neither).
    Revoke {
        agent: String,
        #[clap(long)]
        listing: Option<String>,
        #[clap(long)]
        permission: Option<String>,
    },
    /// Stop trusting a publisher key; listings it signed stop running.
    Untrust { id: String },
    /// Revoke a connection for every agent, here and in Hanzo Cloud.
    Disconnect { provider: String },
    /// Trust packages signed with this ed25519 public key (base64).
    Trust {
        id: String,
        key: String,
        #[clap(long)]
        name: Option<String>,
    },
    /// Where data may go (HIP-1471): local (nothing leaves this machine), hybrid, sovereign or cloud.
    Mode { mode: String },
    /// Mode, installed tools, sandbox support and whether the audit chain is intact.
    Status,
    /// The audit receipts, newest first, after checking the chain.
    Audit {
        #[clap(long, default_value = "20")]
        limit: u64,
    },
}

async fn broker(cmd: BrokerCmd) -> Result<()> {
    use hanzo_mcp::broker::{refuse_agent_cli, state::Mode, Broker};
    // Every mutating person-only broker command refuses agent-spawned environments
    // (`HANZO_AGENT_EXEC` / `HANZO_AGENT_PARENT`) and non-interactive (non-TTY) invocations,
    // even if the binary was copied or renamed outside the shell classifier's name rules.
    let mutating_action = match &cmd {
        BrokerCmd::Install { .. } => Some("install"),
        BrokerCmd::Uninstall { .. } => Some("uninstall"),
        BrokerCmd::Revoke { .. } => Some("revoke"),
        BrokerCmd::Untrust { .. } => Some("untrust"),
        BrokerCmd::Disconnect { .. } => Some("disconnect"),
        BrokerCmd::Approve { .. } => Some("approve"),
        BrokerCmd::Deny { .. } => Some("deny"),
        BrokerCmd::Trust { .. } => Some("trust"),
        BrokerCmd::Mode { .. } => Some("mode"),
        BrokerCmd::Requests | BrokerCmd::Status | BrokerCmd::Audit { .. } => None,
    };
    if let Some(action) = mutating_action {
        if let Some(refused) = refuse_agent_cli(action) {
            println!("{}", serde_json::to_string_pretty(&refused)?);
            std::process::exit(1);
        }
    }
    let b = Broker::from_env();
    let out = match cmd {
        BrokerCmd::Install { dir } => b.install(&dir, true),
        BrokerCmd::Uninstall { listing } => b.uninstall(&listing),
        BrokerCmd::Revoke { agent, listing, permission } => b.take_back(&agent, listing.as_deref(), permission.as_deref()),
        BrokerCmd::Untrust { id } => b.untrust(&id),
        BrokerCmd::Disconnect { provider } => b.disconnect_provider(&provider).await,
        BrokerCmd::Requests => b.pending(),
        BrokerCmd::Approve { request, ttl_secs } => b.approve(&request, ttl_secs),
        BrokerCmd::Deny { request } => b.deny(&request),
        BrokerCmd::Trust { id, key, name } => b.add_trust(&id, &key, name.as_deref()),
        BrokerCmd::Mode { mode } => match Mode::parse(&mode) {
            Some(m) => b.set_mode(m),
            None => anyhow::bail!("mode is local, hybrid, sovereign or cloud"),
        },
        BrokerCmd::Status => b.execute("status", &serde_json::json!({})).await,
        BrokerCmd::Audit { limit } => b.execute("audit", &serde_json::json!({ "limit": limit })).await,
    };
    println!("{}", serde_json::to_string_pretty(&out)?);
    if out.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        std::process::exit(1);
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    // Started by a browser as its native messaging host: relay, nothing else.
    if hanzo_mcp::native::invoked() {
        return hanzo_mcp::native::relay(std::io::stdin(), std::io::stdout());
    }
    let args = Args::parse();
    if let Some(Cmd::Index { dir }) = &args.command {
        let built = hanzo_mcp::trigram::index::build(dir)?;
        println!("indexed {} files under {}", built.files, built.root.display());
        return Ok(());
    }
    if let Some(Cmd::Kai { args }) = args.command {
        let code = tokio::task::spawn_blocking(move || hanzo_mcp::actions::cli::main(&args)).await?;
        std::process::exit(code);
    }
    if let Some(Cmd::Who) = &args.command {
        return say(who_tool::shell().await);
    }
    if let Some(Cmd::Msg { to, text }) = &args.command {
        return say(msg_tool::shell(to.as_deref(), text).await);
    }
    if let Some(Cmd::Job { action }) = args.command {
        return say(job_tool::shell(job_args(action)).await);
    }
    if let Some(Cmd::Doctor { json, fix }) = args.command {
        let report = hanzo_mcp::doctor::run_doctor(fix).await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("{}", hanzo_mcp::doctor::format_doctor(&report));
        }
        if !report.healthy {
            std::process::exit(1);
        }
        return Ok(());
    }
    if let Some(Cmd::Install { target, binary, dry_run }) = args.command {
        let res = hanzo_mcp::doctor::run_install(&target, binary, dry_run)?;
        println!("{}", serde_json::to_string_pretty(&res)?);
        return Ok(());
    }
    if let Some(Cmd::Broker { cmd }) = args.command {
        return broker(cmd).await;
    }

    if let Some(Cmd::Pair { reset }) = args.command {
        let p = if reset { zapd::pair::reset()? } else { zapd::pair::load()? };
        println!("{}", p.code());
        return Ok(());
    }

    if let Some(Cmd::Share { browser, tab, url }) = args.command {
        let share = share::Share::new(browser, tab, url)?;
        let server = MCPServer::new(Config::default(), args.port)?;
        server.add_tool(Box::new(share)).await;
        server.only(&[share::Share::NAME.into()]).await?;
        return server.run_stdio().await;
    }

    // On stdio, logs must never pollute the JSON-RPC stream on stdout.
    let log_target = if args.transport == Transport::Stdio {
        env_logger::Target::Stderr
    } else {
        env_logger::Target::Stdout
    };
    let filter = if args.debug { "debug" } else { "info" };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(filter))
        .target(log_target)
        .init();

    info!("Starting Hanzo MCP Server v{}", env!("CARGO_PKG_VERSION"));

    let config = if args.config.exists() {
        Config::from_file(&args.config)?
    } else {
        Config::default()
    };

    let mut server = MCPServer::new(config, args.port)?;
    for root in args.project_dir {
        server.allow_root(root);
    }
    if !args.tools.is_empty() {
        server.only(&args.tools).await?;
    }

    // Stand for this user's ZAP router and register the native messaging host.
    // On stdio, run asynchronously so browser manifest scans and router join
    // never add latency to the initial `initialize` / `tools/list` handshake;
    // browser tool calls still synchronize through `zap::seat()`'s `OnceLock`.
    if args.transport == Transport::Stdio {
        tokio::task::spawn_blocking(|| {
            hanzo_mcp::zap::seat();
            match hanzo_mcp::native::install() {
                Ok(written) => written
                    .iter()
                    .for_each(|m| info!("[ZAP] native host registered: {}", m.display())),
                Err(e) => log::warn!("[ZAP] native host not registered: {e}"),
            }
        });
        server.run_stdio().await?;
    } else {
        hanzo_mcp::zap::seat();
        match hanzo_mcp::native::install() {
            Ok(written) => written
                .iter()
                .for_each(|m| info!("[ZAP] native host registered: {}", m.display())),
            Err(e) => log::warn!("[ZAP] native host not registered: {e}"),
        }
        info!("[MCP] JSON-RPC HTTP on http://127.0.0.1:{}", args.port);
        server.run().await?;
    }

    Ok(())
}
