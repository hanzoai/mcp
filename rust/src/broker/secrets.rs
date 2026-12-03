//! A declared secret's value, fetched at the moment a sandboxed tool starts and nowhere else.
//!
//! A listing declares a secret by name (HIP-1471 §2.12); its value lives at its one HIP-0136
//! path, `<org>/<app>/<NAME>@<env>`, where `app` is the listing that reads it, `org` is
//! `HANZO_ORG` (else `local`) and `env` is `HANZO_ENV` (else `prod`). HIP-1471 §6 says where:
//!
//! - `local` and `hybrid`: the device's own sealed store, the OS keychain, as service `hanzo` and
//!   account `<org>/<app>/<NAME>@<env>`: macOS `security find-generic-password`, Linux libsecret
//!   `secret-tool lookup`. Windows has no reader here yet and says so.
//! - `sovereign` and `cloud`: KMS, through the `hanzo kms` CLI and HTTP fallback the `vault` and
//!   `connectors` tools use (`HANZO_KMS_URL` names an operator's own KMS).
//!
//! The value goes into that one child's environment under the declared name. It is never
//! returned, logged or written to a receipt, and the broker scrubs it from what the tool prints.

use std::process::{Command, Stdio};

use super::state::Mode;
use crate::hanzo_api::HanzoApi;
use crate::tools::vault_tool::kms_get_secret;

/// `<org>/<app>/<NAME>@<env>`.
pub fn path(app: &str, name: &str) -> String {
    let org = std::env::var("HANZO_ORG").ok().filter(|o| super::manifest::id_ok(o)).unwrap_or_else(|| "local".into());
    format!("{org}/{app}/{name}@{}", env())
}

fn env() -> String {
    std::env::var("HANZO_ENV").ok().filter(|e| super::manifest::id_ok(e)).unwrap_or_else(|| "prod".into())
}

/// The value at `app`'s secret `name`, or `None` when it is not set. `Err` says why it could not
/// be read at all (never the value).
pub async fn resolve(app: &str, name: &str, mode: Mode, api: &HanzoApi) -> Result<Option<String>, String> {
    let full = path(app, name);
    if mode.device_secrets() {
        return keychain(&full);
    }
    if mode == Mode::Sovereign {
        // No Hanzo-hosted dependency at run time (HIP-1471 §7): the operator's own KMS, named.
        let kms = std::env::var("HANZO_KMS_URL").unwrap_or_default();
        let host = reqwest::Url::parse(&kms)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.trim_end_matches('.').to_ascii_lowercase()))
            .unwrap_or_default();
        if host.is_empty() || host == "hanzo.ai" || host.ends_with(".hanzo.ai") {
            return Err("a sovereign workspace reads secrets from the operator's own KMS: set HANZO_KMS_URL to it".into());
        }
    }
    let (key, env) = full.rsplit_once('@').unwrap_or((full.as_str(), "prod"));
    Ok(kms_get_secret(api, key, env).await)
}

fn keychain(account: &str) -> Result<Option<String>, String> {
    let argv: Vec<&str> = if cfg!(target_os = "macos") {
        vec!["security", "find-generic-password", "-s", "hanzo", "-a", account, "-w"]
    } else if cfg!(target_os = "linux") {
        vec!["secret-tool", "lookup", "service", "hanzo", "account", account]
    } else {
        return Err("this platform has no keychain reader yet".into());
    };
    let out = Command::new(argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("{}: {e} (the OS keychain is not available)", argv[0]))?;
    let value = String::from_utf8_lossy(&out.stdout).trim_end_matches(['\n', '\r']).to_string();
    Ok((out.status.success() && !value.is_empty()).then_some(value))
}
