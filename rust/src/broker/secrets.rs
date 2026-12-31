//! A declared secret's value, fetched at the moment a sandboxed tool starts and nowhere else.
//!
//! A listing declares a secret by name (HIP-1471 §2.12); its value lives at its one HIP-0136
//! path, `<org>/<app>/<NAME>@<env>`, where `app` is the listing that reads it, `org` is
//! `HANZO_ORG` (else `local`) and `env` is `HANZO_ENV` (else `prod`). HIP-1471 §6 says where:
//!
//! - `local` and `hybrid`: the device's own sealed store, the OS keychain, as service `hanzo` and
//!   account `<org>/<app>/<NAME>@<env>`: macOS `security find-generic-password`, Linux libsecret
//!   `secret-tool lookup`. Windows has no reader here yet and says so.
//! - `sovereign`: the operator's own KMS over HTTP, named by `HANZO_KMS_URL`.
//! - `cloud`: KMS, through `hanzo kms get`, else its HTTP API.
//!
//! The value goes into that one child's environment under the declared name. It is never
//! returned, logged or written to a receipt, and the broker scrubs it from what the tool prints.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use super::state::Mode;
use crate::hanzo_api::HanzoApi;

/// `<org>/<app>/<NAME>@<env>`.
pub fn path(app: &str, name: &str) -> String {
    let org = std::env::var("HANZO_ORG").ok().filter(|o| super::manifest::id_ok(o)).unwrap_or_else(|| "local".into());
    format!("{org}/{app}/{name}@{}", env())
}

fn env() -> String {
    std::env::var("HANZO_ENV").ok().filter(|e| super::manifest::id_ok(e)).unwrap_or_else(|| "prod".into())
}

/// Validates an operator-supplied sovereign KMS URL: must be `https://` (or loopback `http://`
/// for local testing), never `hanzo.ai` / `*.hanzo.ai`, and never a cloud metadata endpoint.
pub fn validate_sovereign_kms_url(kms: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(kms.trim()).map_err(|_| {
        "a sovereign workspace reads secrets from the operator's own KMS: set HANZO_KMS_URL to an https:// URL outside hanzo.ai".to_string()
    })?;
    let host = url
        .host_str()
        .map(|h| h.trim_matches(|c| c == '[' || c == ']').trim_end_matches('.').to_ascii_lowercase())
        .unwrap_or_default();
    if host.is_empty() || host == "hanzo.ai" || host.ends_with(".hanzo.ai") {
        return Err("a sovereign workspace reads secrets from the operator's own KMS: set HANZO_KMS_URL to it".into());
    }
    let is_loopback = matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1");
    match url.scheme() {
        "https" => {}
        "http" if is_loopback => {}
        _ => {
            return Err(
                "a sovereign workspace requires HANZO_KMS_URL to use https:// (or loopback http:// for local testing)".into(),
            );
        }
    }
    let is_metadata = host == "metadata.google.internal"
        || host == "fd00:ec2::254"
        || host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_link_local());
    if is_metadata {
        return Err("HANZO_KMS_URL may not point to a cloud metadata or link-local address".into());
    }
    Ok(url)
}

/// The value at `app`'s secret `name`, or `None` when it is not set. `Err` says why it could not
/// be read at all (never the value).
pub async fn resolve(app: &str, name: &str, mode: Mode, api: &HanzoApi) -> Result<Option<String>, String> {
    let full = path(app, name);
    if mode.device_secrets() {
        return keychain(&full);
    }
    let (key, env) = full.rsplit_once('@').unwrap_or((full.as_str(), "prod"));
    if mode == Mode::Sovereign {
        // No Hanzo-hosted dependency at run time (HIP-1471 §7): query the operator's own KMS
        // URL directly over HTTP instead of invoking the unchecked `hanzo kms` CLI.
        let kms = std::env::var("HANZO_KMS_URL").unwrap_or_default();
        let validated = validate_sovereign_kms_url(&kms)?;
        let Some(bearer) = api.key() else {
            return Err("sovereign KMS requires a credential (HANZO_API_KEY)".into());
        };
        let client = crate::hanzo_api::shared_no_redirect_client();
        let url = format!("{}/v1/kms/secrets/{}", validated.as_str().trim_end_matches('/'), key.trim_start_matches('/'));
        let resp = client
            .get(&url)
            .timeout(std::time::Duration::from_secs(10))
            .query(&[("env", env)])
            .bearer_auth(bearer)
            .send()
            .await
            .map_err(|e| format!("sovereign KMS unreachable: {e}"))?;
        if !resp.status().is_success() {
            return Ok(None);
        }
        let body: serde_json::Value = resp.json().await.map_err(|e| format!("sovereign KMS response: {e}"))?;
        return Ok(body
            .get("value")
            .or_else(|| body.get("secretValue"))
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string));
    }
    Ok(kms_get_secret(api, key, env).await)
}

/// Resolve the sovereign `hanzo` CLI binary (never `/usr/bin/hanzo` or `/bin/hanzo`).
fn resolve_hanzo_bin() -> PathBuf {
    if let Ok(env_bin) = std::env::var("HANZO_BIN") {
        let p = PathBuf::from(env_bin.trim());
        if !env_bin.trim().is_empty() && p != PathBuf::from("/usr/bin/hanzo") && p != PathBuf::from("/bin/hanzo") {
            return p;
        }
    }
    if let Some(home) = dirs::home_dir() {
        let local = home.join(".local").join("bin").join("hanzo");
        if local.is_file() {
            return local;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join("hanzo");
            if beside.is_file() && beside != PathBuf::from("/usr/bin/hanzo") {
                return beside;
            }
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".local")
        .join("bin")
        .join("hanzo")
}

/// `hanzo kms get`, else the KMS API at `HANZO_KMS_URL` / `KMS_URL` / kms.hanzo.ai.
async fn kms_get_secret(api: &HanzoApi, full_key: &str, env: &str) -> Option<String> {
    let cli = Command::new(resolve_hanzo_bin())
        .args(["kms", "get", full_key, "--env", env, "--raw"])
        .stdin(Stdio::null())
        .output();
    if let Ok(out) = cli {
        let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() && !val.is_empty() {
            return Some(val);
        }
    }
    let kms_base = std::env::var("HANZO_KMS_URL")
        .or_else(|_| std::env::var("KMS_URL"))
        .unwrap_or_else(|_| "https://kms.hanzo.ai".into());
    let bearer = api.key()?;
    let client = crate::hanzo_api::shared_no_redirect_client();
    let url = format!("{}/v1/kms/secrets/{}", kms_base.trim_end_matches('/'), full_key.trim_start_matches('/'));
    let resp = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(10))
        .query(&[("env", env)])
        .bearer_auth(bearer)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = resp.json().await.ok()?;
    body.get("value")
        .or_else(|| body.get("secretValue"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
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
