/// Unified version control tool (HIP-0300)
///
/// Handles local git CLI operations AND native `/v1/git` control-plane actions
/// (pull requests, issues, and remote refs) through Hanzo Cloud (`HANZO_API_URL`,
/// default `https://api.hanzo.ai`).

use anyhow::{anyhow, Result};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::process::Command;

use crate::hanzo_api::{shared_http_client_ref, HanzoApi, SignedOut};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VcsAction {
    Status, Diff, Apply, Commit, Branch, Checkout, Log,
    Blame, Show, Stash, Tag, Remote, Merge, Rebase, CherryPick,
    Reset, Clean, Init, Clone, Fetch, Pull, Push, Config,
    Worktree, Reflog, Shortlog, RevParse, Describe, Bisect,
    // Native /v1/git control-plane actions (PRs, issues, remote refs)
    PrList, PrGet, PrOpen, PrUpdate, PrClose, PrReopen, PrMerge, PrDiff,
    PrComments, PrComment, PrReviews, PrReview,
    IssueList, IssueGet, IssueOpen, IssueUpdate, IssueClose, IssueReopen,
    IssueComments, IssueComment,
    RefList, RefDelete,
    Help,
}

impl Default for VcsAction {
    fn default() -> Self {
        Self::Help
    }
}

impl VcsAction {
    fn is_control_plane(&self) -> bool {
        matches!(
            self,
            Self::PrList
                | Self::PrGet
                | Self::PrOpen
                | Self::PrUpdate
                | Self::PrClose
                | Self::PrReopen
                | Self::PrMerge
                | Self::PrDiff
                | Self::PrComments
                | Self::PrComment
                | Self::PrReviews
                | Self::PrReview
                | Self::IssueList
                | Self::IssueGet
                | Self::IssueOpen
                | Self::IssueUpdate
                | Self::IssueClose
                | Self::IssueReopen
                | Self::IssueComments
                | Self::IssueComment
                | Self::RefList
                | Self::RefDelete
        )
    }

    fn as_str(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Diff => "diff",
            Self::Apply => "apply",
            Self::Commit => "commit",
            Self::Branch => "branch",
            Self::Checkout => "checkout",
            Self::Log => "log",
            Self::Blame => "blame",
            Self::Show => "show",
            Self::Stash => "stash",
            Self::Tag => "tag",
            Self::Remote => "remote",
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry_pick",
            Self::Reset => "reset",
            Self::Clean => "clean",
            Self::Init => "init",
            Self::Clone => "clone",
            Self::Fetch => "fetch",
            Self::Pull => "pull",
            Self::Push => "push",
            Self::Config => "config",
            Self::Worktree => "worktree",
            Self::Reflog => "reflog",
            Self::Shortlog => "shortlog",
            Self::RevParse => "rev_parse",
            Self::Describe => "describe",
            Self::Bisect => "bisect",
            Self::PrList => "pr_list",
            Self::PrGet => "pr_get",
            Self::PrOpen => "pr_open",
            Self::PrUpdate => "pr_update",
            Self::PrClose => "pr_close",
            Self::PrReopen => "pr_reopen",
            Self::PrMerge => "pr_merge",
            Self::PrDiff => "pr_diff",
            Self::PrComments => "pr_comments",
            Self::PrComment => "pr_comment",
            Self::PrReviews => "pr_reviews",
            Self::PrReview => "pr_review",
            Self::IssueList => "issue_list",
            Self::IssueGet => "issue_get",
            Self::IssueOpen => "issue_open",
            Self::IssueUpdate => "issue_update",
            Self::IssueClose => "issue_close",
            Self::IssueReopen => "issue_reopen",
            Self::IssueComments => "issue_comments",
            Self::IssueComment => "issue_comment",
            Self::RefList => "ref_list",
            Self::RefDelete => "ref_delete",
            Self::Help => "help",
        }
    }
}

impl std::str::FromStr for VcsAction {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.to_lowercase().as_str() {
            "status" | "st" => Ok(Self::Status),
            "diff" | "d" => Ok(Self::Diff),
            "apply" | "patch" => Ok(Self::Apply),
            "commit" | "ci" => Ok(Self::Commit),
            "branch" | "br" => Ok(Self::Branch),
            "checkout" | "co" | "switch" => Ok(Self::Checkout),
            "log" | "history" => Ok(Self::Log),
            "blame" => Ok(Self::Blame),
            "show" => Ok(Self::Show),
            "stash" => Ok(Self::Stash),
            "tag" => Ok(Self::Tag),
            "remote" => Ok(Self::Remote),
            "merge" => Ok(Self::Merge),
            "rebase" => Ok(Self::Rebase),
            "cherry_pick" | "cherry-pick" => Ok(Self::CherryPick),
            "reset" => Ok(Self::Reset),
            "clean" => Ok(Self::Clean),
            "init" => Ok(Self::Init),
            "clone" => Ok(Self::Clone),
            "fetch" => Ok(Self::Fetch),
            "pull" => Ok(Self::Pull),
            "push" => Ok(Self::Push),
            "config" => Ok(Self::Config),
            "worktree" => Ok(Self::Worktree),
            "reflog" => Ok(Self::Reflog),
            "shortlog" => Ok(Self::Shortlog),
            "rev_parse" | "rev-parse" => Ok(Self::RevParse),
            "describe" => Ok(Self::Describe),
            "bisect" => Ok(Self::Bisect),
            "pr_list" | "pr-list" => Ok(Self::PrList),
            "pr_get" | "pr-get" => Ok(Self::PrGet),
            "pr_open" | "pr-open" => Ok(Self::PrOpen),
            "pr_update" | "pr-update" => Ok(Self::PrUpdate),
            "pr_close" | "pr-close" => Ok(Self::PrClose),
            "pr_reopen" | "pr-reopen" => Ok(Self::PrReopen),
            "pr_merge" | "pr-merge" => Ok(Self::PrMerge),
            "pr_diff" | "pr-diff" => Ok(Self::PrDiff),
            "pr_comments" | "pr-comments" => Ok(Self::PrComments),
            "pr_comment" | "pr-comment" => Ok(Self::PrComment),
            "pr_reviews" | "pr-reviews" => Ok(Self::PrReviews),
            "pr_review" | "pr-review" => Ok(Self::PrReview),
            "issue_list" | "issue-list" => Ok(Self::IssueList),
            "issue_get" | "issue-get" => Ok(Self::IssueGet),
            "issue_open" | "issue-open" => Ok(Self::IssueOpen),
            "issue_update" | "issue-update" => Ok(Self::IssueUpdate),
            "issue_close" | "issue-close" => Ok(Self::IssueClose),
            "issue_reopen" | "issue-reopen" => Ok(Self::IssueReopen),
            "issue_comments" | "issue-comments" => Ok(Self::IssueComments),
            "issue_comment" | "issue-comment" => Ok(Self::IssueComment),
            "ref_list" | "ref-list" => Ok(Self::RefList),
            "ref_delete" | "ref-delete" => Ok(Self::RefDelete),
            "help" | "" => Ok(Self::Help),
            _ => Err(anyhow!("Unknown action: {}", s)),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GitToolArgs {
    pub action: Option<String>,
    pub path: Option<String>,
    pub message: Option<String>,
    pub branch: Option<String>,
    pub patch: Option<String>,
    pub count: Option<usize>,
    pub staged: Option<bool>,
    pub target: Option<String>,
    pub file: Option<String>,
    pub remote: Option<String>,
    pub url: Option<String>,
    pub key: Option<String>,
    pub value: Option<String>,
    pub args: Option<Vec<String>>,
    pub force: Option<bool>,
    // Native /v1/git control-plane arguments
    pub repo: Option<String>,
    pub number: Option<u64>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub head: Option<String>,
    pub base: Option<String>,
    pub state: Option<String>,
    pub event: Option<String>,
    pub draft: Option<bool>,
    pub method: Option<String>,
    pub comment_id: Option<String>,
    pub delete: Option<bool>,
    pub labels: Option<Vec<String>>,
    pub assignees: Option<Vec<String>>,
    pub reviewers: Option<Vec<String>>,
    pub line: Option<u64>,
    pub commit_id: Option<String>,
    #[serde(rename = "ref")]
    pub git_ref: Option<String>,
    pub prefix: Option<String>,
    pub page: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ControlPlaneRequest {
    pub method: Method,
    pub path: String,
    pub body: Option<Value>,
    pub action_name: &'static str,
}

pub struct GitToolDefinition;

impl GitToolDefinition {
    pub fn schema() -> Value {
        json!({
            "name": "git",
            "description": "Version control & Hanzo Factory /v1/git control plane: local git CLI (status, diff, apply, commit, branch, checkout, log, blame, show, stash, tag, remote, merge, rebase, cherry_pick, reset, clean, init, clone, fetch, pull, push, config, worktree, reflog, shortlog, rev_parse, describe, bisect), pull requests (pr_list, pr_get, pr_open, pr_update, pr_close, pr_reopen, pr_merge, pr_diff, pr_comments, pr_comment, pr_reviews, pr_review), issues (issue_list, issue_get, issue_open, issue_update, issue_close, issue_reopen, issue_comments, issue_comment), and remote refs (ref_list, ref_delete)",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "status", "diff", "apply", "commit", "branch", "checkout", "log",
                            "blame", "show", "stash", "tag", "remote", "merge", "rebase",
                            "cherry_pick", "reset", "clean", "init", "clone", "fetch", "pull",
                            "push", "config", "worktree", "reflog", "shortlog", "rev_parse",
                            "describe", "bisect",
                            "pr_list", "pr_get", "pr_open", "pr_update", "pr_close", "pr_reopen",
                            "pr_merge", "pr_diff", "pr_comments", "pr_comment", "pr_reviews", "pr_review",
                            "issue_list", "issue_get", "issue_open", "issue_update", "issue_close",
                            "issue_reopen", "issue_comments", "issue_comment",
                            "ref_list", "ref_delete",
                            "help"
                        ],
                        "description": "VCS or /v1/git control-plane action"
                    },
                    "path": { "type": "string", "description": "Repository path (local git) or file path for inline PR comment", "default": "." },
                    "message": { "type": "string", "description": "Commit message, tag message, or fallback PR/issue/comment body" },
                    "branch": { "type": "string", "description": "Branch name. To publish an authorized branch, use git action push with path, remote and branch. The output contains Git porcelain ref updates." },
                    "patch": { "type": "string", "description": "Patch content for apply" },
                    "count": { "type": "number", "description": "Number of entries or page limit", "default": 10 },
                    "staged": { "type": "boolean", "description": "Show staged changes only" },
                    "target": { "type": "string", "description": "Target ref, subcommand, or commit" },
                    "file": { "type": "string", "description": "File path" },
                    "remote": { "type": "string", "description": "Remote name" },
                    "url": { "type": "string", "description": "URL for clone/remote" },
                    "key": { "type": "string", "description": "Config key" },
                    "value": { "type": "string", "description": "Config value" },
                    "force": { "type": "boolean", "description": "Force operation" },
                    "repo": { "type": "string", "description": "Repository handle for /v1/git control-plane actions (e.g. 'mcp' or 'hanzoai/mcp')" },
                    "number": { "type": "integer", "description": "Pull request or issue number" },
                    "title": { "type": "string", "description": "Pull request or issue title" },
                    "body": { "type": "string", "description": "Pull request, issue, comment, or review body" },
                    "head": { "type": "string", "description": "Pull request head branch" },
                    "base": { "type": "string", "description": "Pull request base branch" },
                    "state": { "type": "string", "description": "Filter or update state (e.g. open, closed, merged)" },
                    "event": { "type": "string", "description": "PR review event (APPROVE, REQUEST_CHANGES, COMMENT)" },
                    "draft": { "type": "boolean", "description": "Mark pull request as draft" },
                    "method": { "type": "string", "description": "PR merge method (ff, merge, squash, rebase) or 'delete' for pr_comment" },
                    "comment_id": { "type": "string", "description": "Comment ID when deleting a PR comment" },
                    "delete": { "type": "boolean", "description": "Delete a PR comment (with comment_id) or delete branch on pr_merge" },
                    "labels": { "type": "array", "items": { "type": "string" }, "description": "Labels for PRs or issues" },
                    "assignees": { "type": "array", "items": { "type": "string" }, "description": "Assignees for issues" },
                    "reviewers": { "type": "array", "items": { "type": "string" }, "description": "Reviewers for pull requests" },
                    "line": { "type": "integer", "description": "Line number for inline PR comment" },
                    "commit_id": { "type": "string", "description": "Commit SHA for PR comment or review" },
                    "ref": { "type": "string", "description": "Remote ref name for ref_delete (e.g. refs/heads/old-branch)" },
                    "prefix": { "type": "string", "description": "Optional ref prefix filter for ref_list" },
                    "page": { "type": "integer", "description": "Pagination page number for list actions" }
                },
                "required": ["action"]
            }
        })
    }
}

pub struct GitTool {
    cwd: String,
    api: HanzoApi,
}

impl Default for GitTool {
    fn default() -> Self {
        Self::new()
    }
}

impl GitTool {
    pub fn new() -> Self {
        Self::with_api(HanzoApi::from_env())
    }

    pub fn with_api(api: HanzoApi) -> Self {
        Self {
            cwd: std::env::current_dir()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|_| ".".to_string()),
            api,
        }
    }

    pub async fn execute(&self, args: GitToolArgs) -> Result<Value> {
        let action: VcsAction = args.action.as_deref().unwrap_or("help").parse()?;
        if action.is_control_plane() {
            let req = build_control_plane_request(&action, &args)?;
            return self.execute_control_plane(req).await;
        }

        let cwd = args.path.as_deref().unwrap_or(&self.cwd);

        match action {
            VcsAction::Status => self.status(cwd).await,
            VcsAction::Diff => self.diff(cwd, &args).await,
            VcsAction::Apply => self.apply(cwd, &args).await,
            VcsAction::Commit => self.commit(cwd, &args).await,
            VcsAction::Branch => self.branch(cwd, &args).await,
            VcsAction::Checkout => self.checkout(cwd, &args).await,
            VcsAction::Log => self.log(cwd, &args).await,
            VcsAction::Blame => self.blame(cwd, &args).await,
            VcsAction::Show => self.show(cwd, &args).await,
            VcsAction::Stash => self.stash(cwd, &args).await,
            VcsAction::Tag => self.tag(cwd, &args).await,
            VcsAction::Remote => self.remote(cwd, &args).await,
            VcsAction::Merge => self.merge(cwd, &args).await,
            VcsAction::Rebase => self.rebase(cwd, &args).await,
            VcsAction::CherryPick => self.cherry_pick(cwd, &args).await,
            VcsAction::Reset => self.reset(cwd, &args).await,
            VcsAction::Clean => self.clean(cwd, &args).await,
            VcsAction::Init => self.init(cwd).await,
            VcsAction::Clone => self.clone_repo(cwd, &args).await,
            VcsAction::Fetch => self.fetch(cwd, &args).await,
            VcsAction::Pull => self.pull(cwd, &args).await,
            VcsAction::Push => self.push(cwd, &args).await,
            VcsAction::Config => self.config(cwd, &args).await,
            VcsAction::Worktree => self.worktree(cwd, &args).await,
            VcsAction::Reflog => self.reflog(cwd, &args).await,
            VcsAction::Shortlog => self.shortlog(cwd, &args).await,
            VcsAction::RevParse => self.rev_parse(cwd, &args).await,
            VcsAction::Describe => self.describe(cwd, &args).await,
            VcsAction::Bisect => self.bisect(cwd, &args).await,
            VcsAction::Help => Ok(self.help()),
            _ => unreachable!("control-plane actions handled above"),
        }
    }

    async fn execute_control_plane(&self, req: ControlPlaneRequest) -> Result<Value> {
        let token = self.api.require_key().map_err(|e| anyhow!(e))?;
        let base = self.api.base_url().trim_end_matches('/');
        let url = format!("{base}{}", req.path);

        let mut builder = shared_http_client_ref()
            .request(req.method.clone(), &url)
            .bearer_auth(&token)
            .header(reqwest::header::ACCEPT, "application/json, text/plain;q=0.9");
        if let Some(body) = &req.body {
            builder = builder.json(body);
        }

        let resp = builder.send().await?;
        let status = resp.status();
        let status_code = status.as_u16();
        if status_code == 401 {
            return Err(SignedOut.into());
        }
        let text = resp.text().await?;
        if !status.is_success() {
            let detail = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| {
                    v.get("detail")
                        .or_else(|| v.get("message"))
                        .or_else(|| v.get("error"))
                        .and_then(|s| s.as_str().map(str::to_string))
                })
                .unwrap_or_else(|| text.trim().to_string());
            return Err(anyhow!("git control plane {} {} failed ({}): {}", req.method, req.path, status_code, detail));
        }

        let data = if status_code == 204 || text.trim().is_empty() {
            json!({ "ok": true, "status": status_code })
        } else if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            parsed
        } else {
            json!({ "diff": text })
        };

        Ok(json!({
            "ok": true,
            "data": data,
            "error": null,
            "meta": {
                "tool": "git",
                "action": req.action_name,
                "method": req.method.as_str(),
                "path": req.path,
            }
        }))
    }

    async fn git(&self, cwd: &str, args: &[&str]) -> Result<String> {
        // A monitor named in the repository's configuration is a program git would run: off.
        let output = Command::new("git")
            .args(["-c", "core.fsmonitor=false"])
            .args(args)
            .current_dir(cwd)
            .output()
            .await?;

        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).to_string())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(anyhow!("git error: {}", stderr.trim()))
        }
    }

    async fn status(&self, cwd: &str) -> Result<Value> {
        let out = self.git(cwd, &["status", "--porcelain=v1"]).await?;
        let branch = self.git(cwd, &["branch", "--show-current"]).await
            .unwrap_or_default().trim().to_string();

        let files: Vec<Value> = out.lines()
            .filter(|l| !l.is_empty())
            .map(|l| {
                let status = &l[..2];
                let file = l[3..].trim();
                json!({ "status": status.trim(), "file": file })
            })
            .collect();

        Ok(json!({
            "ok": true,
            "data": { "branch": branch, "files": files, "clean": files.is_empty() },
            "error": null,
            "meta": { "tool": "git", "action": "status" }
        }))
    }

    async fn diff(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let mut git_args = vec!["diff"];
        if args.staged.unwrap_or(false) {
            git_args.push("--staged");
        }
        let out = self.git(cwd, &git_args).await?;

        Ok(json!({
            "ok": true,
            "data": { "diff": out, "lines": out.lines().count() },
            "error": null,
            "meta": { "tool": "git", "action": "diff" }
        }))
    }

    async fn apply(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let patch = args.patch.as_deref()
            .ok_or_else(|| anyhow!("patch content required"))?;

        // Write patch to temp file and apply
        let tmp = format!("{}/.__vcs_patch_tmp", cwd);
        tokio::fs::write(&tmp, patch).await?;
        let result = self.git(cwd, &["apply", &tmp]).await;
        let _ = tokio::fs::remove_file(&tmp).await;

        match result {
            Ok(_) => Ok(json!({
                "ok": true,
                "data": { "applied": true },
                "error": null,
                "meta": { "tool": "git", "action": "apply" }
            })),
            Err(e) => Ok(json!({
                "ok": false,
                "data": null,
                "error": { "code": "APPLY_FAILED", "message": e.to_string() },
                "meta": { "tool": "git", "action": "apply" }
            })),
        }
    }

    async fn commit(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let message = args.message.as_deref()
            .ok_or_else(|| anyhow!("message required"))?;

        let out = self.git(cwd, &["commit", "-m", message]).await?;

        Ok(json!({
            "ok": true,
            "data": { "output": out.trim() },
            "error": null,
            "meta": { "tool": "git", "action": "commit" }
        }))
    }

    async fn branch(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        if let Some(name) = &args.branch {
            let out = self.git(cwd, &["branch", name]).await?;
            Ok(json!({
                "ok": true,
                "data": { "created": name, "output": out.trim() },
                "error": null,
                "meta": { "tool": "git", "action": "branch" }
            }))
        } else {
            let out = self.git(cwd, &["branch", "-a"]).await?;
            let branches: Vec<&str> = out.lines().map(|l| l.trim()).collect();
            Ok(json!({
                "ok": true,
                "data": { "branches": branches },
                "error": null,
                "meta": { "tool": "git", "action": "branch" }
            }))
        }
    }

    async fn checkout(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let branch = args.branch.as_deref()
            .ok_or_else(|| anyhow!("branch required"))?;

        let out = self.git(cwd, &["checkout", branch]).await?;

        Ok(json!({
            "ok": true,
            "data": { "branch": branch, "output": out.trim() },
            "error": null,
            "meta": { "tool": "git", "action": "checkout" }
        }))
    }

    async fn log(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let count = args.count.unwrap_or(10).to_string();
        let out = self.git(cwd, &["log", "--oneline", "-n", &count]).await?;

        let entries: Vec<Value> = out.lines()
            .filter(|l| !l.is_empty())
            .map(|l| {
                let parts: Vec<&str> = l.splitn(2, ' ').collect();
                json!({
                    "hash": parts.first().unwrap_or(&""),
                    "message": parts.get(1).unwrap_or(&"")
                })
            })
            .collect();

        Ok(json!({
            "ok": true,
            "data": { "entries": entries, "count": entries.len() },
            "error": null,
            "meta": { "tool": "git", "action": "log" }
        }))
    }

    async fn blame(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let file = args.file.as_deref().or(args.target.as_deref()).ok_or_else(|| anyhow!("file required"))?;
        let out = self.git(cwd, &["blame", "--porcelain", file]).await?;
        Ok(json!({"ok": true, "data": {"output": out}, "meta": {"tool": "git", "action": "blame"}}))
    }

    async fn show(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let target = args.target.as_deref().unwrap_or("HEAD");
        let out = self.git(cwd, &["show", "--stat", target]).await?;
        Ok(json!({"ok": true, "data": {"output": out}, "meta": {"tool": "git", "action": "show"}}))
    }

    async fn stash(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let sub = args.target.as_deref().unwrap_or("list");
        let mut cmd = vec!["stash"];
        cmd.push(sub);
        if let Some(msg) = args.message.as_deref() { if sub == "push" { cmd.push("-m"); cmd.push(msg); } }
        let out = self.git(cwd, &cmd).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "stash"}}))
    }

    async fn tag(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        if let Some(name) = args.target.as_deref() {
            let mut cmd = vec!["tag"];
            if let Some(msg) = args.message.as_deref() { cmd.extend_from_slice(&["-a", name, "-m", msg]); } else { cmd.push(name); }
            let out = self.git(cwd, &cmd).await?;
            Ok(json!({"ok": true, "data": {"created": name, "output": out.trim()}, "meta": {"tool": "git", "action": "tag"}}))
        } else {
            let out = self.git(cwd, &["tag", "-l"]).await?;
            let tags: Vec<&str> = out.lines().collect();
            Ok(json!({"ok": true, "data": {"tags": tags}, "meta": {"tool": "git", "action": "tag"}}))
        }
    }

    async fn remote(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let sub = args.target.as_deref().unwrap_or("list");
        match sub {
            "list" => { let out = self.git(cwd, &["remote", "-v"]).await?; Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "remote"}})) }
            "add" => { let name = args.remote.as_deref().ok_or_else(|| anyhow!("remote name required"))?; let url = args.url.as_deref().ok_or_else(|| anyhow!("url required"))?; let out = self.git(cwd, &["remote", "add", name, url]).await?; Ok(json!({"ok": true, "data": {"added": name, "output": out.trim()}, "meta": {"tool": "git", "action": "remote"}})) }
            "remove" => { let name = args.remote.as_deref().ok_or_else(|| anyhow!("remote name required"))?; let out = self.git(cwd, &["remote", "remove", name]).await?; Ok(json!({"ok": true, "data": {"removed": name, "output": out.trim()}, "meta": {"tool": "git", "action": "remote"}})) }
            _ => { let out = self.git(cwd, &["remote", sub]).await?; Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "remote"}})) }
        }
    }

    async fn merge(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let branch = args.branch.as_deref().or(args.target.as_deref()).ok_or_else(|| anyhow!("branch required"))?;
        let out = self.git(cwd, &["merge", branch]).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "merge"}}))
    }

    async fn rebase(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let target = args.target.as_deref().or(args.branch.as_deref()).ok_or_else(|| anyhow!("target required"))?;
        let out = self.git(cwd, &["rebase", target]).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "rebase"}}))
    }

    async fn cherry_pick(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let commit = args.target.as_deref().ok_or_else(|| anyhow!("commit hash required"))?;
        let out = self.git(cwd, &["cherry-pick", commit]).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "cherry_pick"}}))
    }

    async fn reset(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let target = args.target.as_deref().unwrap_or("HEAD");
        let mode = if args.force.unwrap_or(false) { "--hard" } else { "--mixed" };
        let out = self.git(cwd, &["reset", mode, target]).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "reset"}}))
    }

    async fn clean(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let mut cmd = vec!["clean", "-fd"];
        if args.force.unwrap_or(false) { cmd.push("-x"); }
        let out = self.git(cwd, &cmd).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "clean"}}))
    }

    async fn init(&self, cwd: &str) -> Result<Value> {
        let out = self.git(cwd, &["init"]).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "init"}}))
    }

    async fn clone_repo(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let url = args.url.as_deref().or(args.target.as_deref()).ok_or_else(|| anyhow!("url required"))?;
        let mut cmd = vec!["clone", url];
        if let Some(path) = args.file.as_deref() { cmd.push(path); }
        let out = self.git(cwd, &cmd).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "clone"}}))
    }

    async fn fetch(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let remote = args.remote.as_deref().unwrap_or("origin");
        let out = self.git(cwd, &["fetch", remote]).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "fetch"}}))
    }

    async fn pull(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let remote = args.remote.as_deref().unwrap_or("origin");
        let mut cmd = vec!["pull", remote];
        if let Some(branch) = args.branch.as_deref() { cmd.push(branch); }
        let out = self.git(cwd, &cmd).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "pull"}}))
    }

    async fn push(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let remote = args.remote.as_deref().unwrap_or("origin");
        let mut cmd = vec!["push", "--porcelain", remote];
        if let Some(branch) = args.branch.as_deref() { cmd.push(branch); }
        if args.force.unwrap_or(false) { cmd.push("--force"); }
        let out = self.git(cwd, &cmd).await?;
        Ok(json!({"ok": true, "data": {"output": push_updates(&out)}, "meta": {"tool": "git", "action": "push"}}))
    }

    async fn config(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        if let Some(key) = args.key.as_deref() {
            if let Some(val) = args.value.as_deref() {
                let out = self.git(cwd, &["config", key, val]).await?;
                Ok(json!({"ok": true, "data": {"set": key, "value": val, "output": out.trim()}, "meta": {"tool": "git", "action": "config"}}))
            } else {
                let out = self.git(cwd, &["config", "--get", key]).await?;
                Ok(json!({"ok": true, "data": {"key": key, "value": out.trim()}, "meta": {"tool": "git", "action": "config"}}))
            }
        } else {
            let out = self.git(cwd, &["config", "--list"]).await?;
            Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "config"}}))
        }
    }

    async fn worktree(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let sub = args.target.as_deref().unwrap_or("list");
        let mut cmd = vec!["worktree", sub];
        if let Some(path) = args.file.as_deref() { cmd.push(path); }
        if let Some(branch) = args.branch.as_deref() { cmd.push(branch); }
        let out = self.git(cwd, &cmd).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "worktree"}}))
    }

    async fn reflog(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let count = args.count.unwrap_or(10).to_string();
        let out = self.git(cwd, &["reflog", "-n", &count]).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "reflog"}}))
    }

    async fn shortlog(&self, cwd: &str, _args: &GitToolArgs) -> Result<Value> {
        let out = self.git(cwd, &["shortlog", "-sn", "HEAD"]).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "shortlog"}}))
    }

    async fn rev_parse(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let target = args.target.as_deref().unwrap_or("HEAD");
        let out = self.git(cwd, &["rev-parse", target]).await?;
        Ok(json!({"ok": true, "data": {"hash": out.trim()}, "meta": {"tool": "git", "action": "rev_parse"}}))
    }

    async fn describe(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let target = args.target.as_deref().unwrap_or("HEAD");
        let out = self.git(cwd, &["describe", "--tags", "--always", target]).await?;
        Ok(json!({"ok": true, "data": {"description": out.trim()}, "meta": {"tool": "git", "action": "describe"}}))
    }

    async fn bisect(&self, cwd: &str, args: &GitToolArgs) -> Result<Value> {
        let sub = args.target.as_deref().unwrap_or("status");
        let mut cmd = vec!["bisect", sub];
        if let Some(commit) = args.branch.as_deref() { cmd.push(commit); }
        let out = self.git(cwd, &cmd).await?;
        Ok(json!({"ok": true, "data": {"output": out.trim()}, "meta": {"tool": "git", "action": "bisect"}}))
    }

    fn help(&self) -> Value {
        json!({
            "ok": true,
            "data": {
                "tool": "git",
                "actions": {
                    "status": "Working tree status",
                    "diff": "Show differences (unified patch format)",
                    "apply": "Apply patch (requires patch)",
                    "commit": "Create commit (requires message)",
                    "branch": "List or create branches",
                    "checkout": "Switch branches (requires branch)",
                    "log": "Commit history (optional count)",
                    "pr_list": "List pull requests (GET /v1/git/repos/{repo}/pulls)",
                    "pr_get": "Get pull request by number (GET /v1/git/repos/{repo}/pulls/{number})",
                    "pr_open": "Open pull request (POST /v1/git/repos/{repo}/pulls)",
                    "pr_update": "Update pull request (PATCH /v1/git/repos/{repo}/pulls/{number})",
                    "pr_close": "Close pull request (POST /v1/git/repos/{repo}/pulls/{number}/close)",
                    "pr_reopen": "Reopen pull request (POST /v1/git/repos/{repo}/pulls/{number}/reopen)",
                    "pr_merge": "Merge pull request (POST /v1/git/repos/{repo}/pulls/{number}/merge)",
                    "pr_diff": "Get pull request unified diff (GET /v1/git/repos/{repo}/pulls/{number}/diff)",
                    "pr_comments": "List PR comments (GET /v1/git/repos/{repo}/pulls/{number}/comments)",
                    "pr_comment": "Post or delete PR comment (POST/DELETE /v1/git/repos/{repo}/pulls/{number}/comments)",
                    "pr_reviews": "List PR reviews (GET /v1/git/repos/{repo}/pulls/{number}/reviews)",
                    "pr_review": "Submit PR review (POST /v1/git/repos/{repo}/pulls/{number}/reviews)",
                    "issue_list": "List issues (GET /v1/git/repos/{repo}/issues)",
                    "issue_get": "Get issue by number (GET /v1/git/repos/{repo}/issues/{number})",
                    "issue_open": "Open issue (POST /v1/git/repos/{repo}/issues)",
                    "issue_update": "Update issue (PATCH /v1/git/repos/{repo}/issues/{number})",
                    "issue_close": "Close issue (POST /v1/git/repos/{repo}/issues/{number}/close)",
                    "issue_reopen": "Reopen issue (POST /v1/git/repos/{repo}/issues/{number}/reopen)",
                    "issue_comments": "List issue comments (GET /v1/git/repos/{repo}/issues/{number}/comments)",
                    "issue_comment": "Post issue comment (POST /v1/git/repos/{repo}/issues/{number}/comments)",
                    "ref_list": "List remote refs (GET /v1/git/repos/{repo}/refs)",
                    "ref_delete": "Delete remote ref (DELETE /v1/git/repos/{repo}/refs?ref=...)"
                }
            },
            "error": null,
            "meta": { "tool": "git", "action": "help" }
        })
    }
}

fn require_repo(args: &GitToolArgs) -> Result<String> {
    let raw = args
        .repo
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("repo required for /v1/git control-plane action"))?;
    let trimmed = raw.strip_suffix(".git").unwrap_or(raw).trim_matches('/');
    if trimmed.is_empty() || trimmed.contains("..") || trimmed.contains('?') || trimmed.contains('#') {
        return Err(anyhow!("invalid repo handle: {raw:?}"));
    }
    Ok(trimmed
        .split('/')
        .map(percent_encode)
        .collect::<Vec<_>>()
        .join("/"))
}

fn require_number(args: &GitToolArgs) -> Result<u64> {
    args.number
        .filter(|&n| n > 0)
        .ok_or_else(|| anyhow!("number required"))
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(&mut out, "%{b:02X}");
            }
        }
    }
    out
}

fn append_query(base: String, params: &[(&str, String)]) -> String {
    if params.is_empty() {
        return base;
    }
    let query = params
        .iter()
        .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{base}?{query}")
}

pub(crate) fn build_control_plane_request(
    action: &VcsAction,
    args: &GitToolArgs,
) -> Result<ControlPlaneRequest> {
    let repo = require_repo(args)?;
    let action_name = action.as_str();

    match action {
        VcsAction::PrList => {
            let mut q = Vec::new();
            if let Some(state) = args.state.as_deref().filter(|s| !s.is_empty()) {
                q.push(("state", state.to_string()));
            }
            if let Some(base) = args.base.as_deref().filter(|s| !s.is_empty()) {
                q.push(("base", base.to_string()));
            }
            if let Some(head) = args.head.as_deref().or(args.branch.as_deref()).filter(|s| !s.is_empty()) {
                q.push(("head", head.to_string()));
            }
            if let Some(limit) = args.count {
                q.push(("limit", limit.to_string()));
            }
            if let Some(page) = args.page {
                q.push(("page", page.to_string()));
            }
            Ok(ControlPlaneRequest {
                method: Method::GET,
                path: append_query(format!("/v1/git/repos/{repo}/pulls"), &q),
                body: None,
                action_name,
            })
        }
        VcsAction::PrGet => {
            let number = require_number(args)?;
            Ok(ControlPlaneRequest {
                method: Method::GET,
                path: format!("/v1/git/repos/{repo}/pulls/{number}"),
                body: None,
                action_name,
            })
        }
        VcsAction::PrOpen => {
            let title = args
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("title required for pr_open"))?;
            let head = args
                .head
                .as_deref()
                .or(args.branch.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("head branch required for pr_open"))?;
            let mut map = Map::new();
            map.insert("title".into(), json!(title));
            map.insert("head".into(), json!(head));
            if let Some(base) = args.base.as_deref().filter(|s| !s.is_empty()) {
                map.insert("base".into(), json!(base));
            }
            if let Some(body) = args.body.as_deref().or(args.message.as_deref()) {
                map.insert("body".into(), json!(body));
            }
            if let Some(draft) = args.draft {
                map.insert("draft".into(), json!(draft));
            }
            if let Some(labels) = &args.labels {
                map.insert("labels".into(), json!(labels));
            }
            if let Some(reviewers) = &args.reviewers {
                map.insert("reviewers".into(), json!(reviewers));
            }
            Ok(ControlPlaneRequest {
                method: Method::POST,
                path: format!("/v1/git/repos/{repo}/pulls"),
                body: Some(Value::Object(map)),
                action_name,
            })
        }
        VcsAction::PrUpdate => {
            let number = require_number(args)?;
            let mut map = Map::new();
            if let Some(title) = args.title.as_deref() {
                map.insert("title".into(), json!(title));
            }
            if let Some(body) = args.body.as_deref().or(args.message.as_deref()) {
                map.insert("body".into(), json!(body));
            }
            if let Some(base) = args.base.as_deref() {
                map.insert("base".into(), json!(base));
            }
            if let Some(state) = args.state.as_deref() {
                map.insert("state".into(), json!(state));
            }
            if let Some(draft) = args.draft {
                map.insert("draft".into(), json!(draft));
            }
            if let Some(labels) = &args.labels {
                map.insert("labels".into(), json!(labels));
            }
            if let Some(reviewers) = &args.reviewers {
                map.insert("reviewers".into(), json!(reviewers));
            }
            if map.is_empty() {
                return Err(anyhow!("pr_update requires at least one field to update"));
            }
            Ok(ControlPlaneRequest {
                method: Method::PATCH,
                path: format!("/v1/git/repos/{repo}/pulls/{number}"),
                body: Some(Value::Object(map)),
                action_name,
            })
        }
        VcsAction::PrClose => {
            let number = require_number(args)?;
            Ok(ControlPlaneRequest {
                method: Method::POST,
                path: format!("/v1/git/repos/{repo}/pulls/{number}/close"),
                body: None,
                action_name,
            })
        }
        VcsAction::PrReopen => {
            let number = require_number(args)?;
            Ok(ControlPlaneRequest {
                method: Method::POST,
                path: format!("/v1/git/repos/{repo}/pulls/{number}/reopen"),
                body: None,
                action_name,
            })
        }
        VcsAction::PrMerge => {
            let number = require_number(args)?;
            let mut map = Map::new();
            if let Some(method) = args.method.as_deref().filter(|s| !s.is_empty()) {
                map.insert("method".into(), json!(method));
            }
            if let Some(title) = args.title.as_deref() {
                map.insert("commit_title".into(), json!(title));
            }
            if let Some(msg) = args.message.as_deref().or(args.body.as_deref()) {
                map.insert("commit_message".into(), json!(msg));
            }
            if let Some(del) = args.delete {
                map.insert("delete_branch".into(), json!(del));
            }
            Ok(ControlPlaneRequest {
                method: Method::POST,
                path: format!("/v1/git/repos/{repo}/pulls/{number}/merge"),
                body: (!map.is_empty()).then_some(Value::Object(map)),
                action_name,
            })
        }
        VcsAction::PrDiff => {
            let number = require_number(args)?;
            Ok(ControlPlaneRequest {
                method: Method::GET,
                path: format!("/v1/git/repos/{repo}/pulls/{number}/diff"),
                body: None,
                action_name,
            })
        }
        VcsAction::PrComments => {
            let number = require_number(args)?;
            let mut q = Vec::new();
            if let Some(limit) = args.count {
                q.push(("limit", limit.to_string()));
            }
            if let Some(page) = args.page {
                q.push(("page", page.to_string()));
            }
            Ok(ControlPlaneRequest {
                method: Method::GET,
                path: append_query(format!("/v1/git/repos/{repo}/pulls/{number}/comments"), &q),
                body: None,
                action_name,
            })
        }
        VcsAction::PrComment => {
            let number = require_number(args)?;
            let is_delete = args.delete.unwrap_or(false)
                || args
                    .method
                    .as_deref()
                    .is_some_and(|m| m.eq_ignore_ascii_case("delete"));
            if is_delete {
                let comment_id = args
                    .comment_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("comment_id required to delete PR comment"))?;
                return Ok(ControlPlaneRequest {
                    method: Method::DELETE,
                    path: append_query(
                        format!("/v1/git/repos/{repo}/pulls/{number}/comments"),
                        &[("id", comment_id.to_string())],
                    ),
                    body: None,
                    action_name,
                });
            }
            let body = args
                .body
                .as_deref()
                .or(args.message.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("body or message required for pr_comment"))?;
            let mut map = Map::new();
            map.insert("body".into(), json!(body));
            if let Some(file) = args.file.as_deref().or(args.path.as_deref()).filter(|s| !s.is_empty() && *s != ".") {
                map.insert("path".into(), json!(file));
            }
            if let Some(line) = args.line {
                map.insert("line".into(), json!(line));
            }
            if let Some(commit_id) = args.commit_id.as_deref().filter(|s| !s.is_empty()) {
                map.insert("commit_id".into(), json!(commit_id));
            }
            Ok(ControlPlaneRequest {
                method: Method::POST,
                path: format!("/v1/git/repos/{repo}/pulls/{number}/comments"),
                body: Some(Value::Object(map)),
                action_name,
            })
        }
        VcsAction::PrReviews => {
            let number = require_number(args)?;
            Ok(ControlPlaneRequest {
                method: Method::GET,
                path: format!("/v1/git/repos/{repo}/pulls/{number}/reviews"),
                body: None,
                action_name,
            })
        }
        VcsAction::PrReview => {
            let number = require_number(args)?;
            let mut map = Map::new();
            if let Some(event) = args.event.as_deref().or(args.state.as_deref()).filter(|s| !s.is_empty()) {
                map.insert("event".into(), json!(event));
            }
            if let Some(body) = args.body.as_deref().or(args.message.as_deref()).filter(|s| !s.is_empty()) {
                map.insert("body".into(), json!(body));
            }
            if let Some(commit_id) = args.commit_id.as_deref().filter(|s| !s.is_empty()) {
                map.insert("commit_id".into(), json!(commit_id));
            }
            if map.is_empty() {
                return Err(anyhow!("pr_review requires event/state or body"));
            }
            Ok(ControlPlaneRequest {
                method: Method::POST,
                path: format!("/v1/git/repos/{repo}/pulls/{number}/reviews"),
                body: Some(Value::Object(map)),
                action_name,
            })
        }
        VcsAction::IssueList => {
            let mut q = Vec::new();
            if let Some(state) = args.state.as_deref().filter(|s| !s.is_empty()) {
                q.push(("state", state.to_string()));
            }
            if let Some(labels) = &args.labels {
                if !labels.is_empty() {
                    q.push(("labels", labels.join(",")));
                }
            }
            if let Some(assignee) = args.assignees.as_ref().and_then(|v| v.first()) {
                q.push(("assignee", assignee.clone()));
            }
            if let Some(limit) = args.count {
                q.push(("limit", limit.to_string()));
            }
            if let Some(page) = args.page {
                q.push(("page", page.to_string()));
            }
            Ok(ControlPlaneRequest {
                method: Method::GET,
                path: append_query(format!("/v1/git/repos/{repo}/issues"), &q),
                body: None,
                action_name,
            })
        }
        VcsAction::IssueGet => {
            let number = require_number(args)?;
            Ok(ControlPlaneRequest {
                method: Method::GET,
                path: format!("/v1/git/repos/{repo}/issues/{number}"),
                body: None,
                action_name,
            })
        }
        VcsAction::IssueOpen => {
            let title = args
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("title required for issue_open"))?;
            let mut map = Map::new();
            map.insert("title".into(), json!(title));
            if let Some(body) = args.body.as_deref().or(args.message.as_deref()) {
                map.insert("body".into(), json!(body));
            }
            if let Some(labels) = &args.labels {
                map.insert("labels".into(), json!(labels));
            }
            if let Some(assignees) = &args.assignees {
                map.insert("assignees".into(), json!(assignees));
            }
            Ok(ControlPlaneRequest {
                method: Method::POST,
                path: format!("/v1/git/repos/{repo}/issues"),
                body: Some(Value::Object(map)),
                action_name,
            })
        }
        VcsAction::IssueUpdate => {
            let number = require_number(args)?;
            let mut map = Map::new();
            if let Some(title) = args.title.as_deref() {
                map.insert("title".into(), json!(title));
            }
            if let Some(body) = args.body.as_deref().or(args.message.as_deref()) {
                map.insert("body".into(), json!(body));
            }
            if let Some(state) = args.state.as_deref() {
                map.insert("state".into(), json!(state));
            }
            if let Some(labels) = &args.labels {
                map.insert("labels".into(), json!(labels));
            }
            if let Some(assignees) = &args.assignees {
                map.insert("assignees".into(), json!(assignees));
            }
            if map.is_empty() {
                return Err(anyhow!("issue_update requires at least one field to update"));
            }
            Ok(ControlPlaneRequest {
                method: Method::PATCH,
                path: format!("/v1/git/repos/{repo}/issues/{number}"),
                body: Some(Value::Object(map)),
                action_name,
            })
        }
        VcsAction::IssueClose => {
            let number = require_number(args)?;
            Ok(ControlPlaneRequest {
                method: Method::POST,
                path: format!("/v1/git/repos/{repo}/issues/{number}/close"),
                body: None,
                action_name,
            })
        }
        VcsAction::IssueReopen => {
            let number = require_number(args)?;
            Ok(ControlPlaneRequest {
                method: Method::POST,
                path: format!("/v1/git/repos/{repo}/issues/{number}/reopen"),
                body: None,
                action_name,
            })
        }
        VcsAction::IssueComments => {
            let number = require_number(args)?;
            let mut q = Vec::new();
            if let Some(limit) = args.count {
                q.push(("limit", limit.to_string()));
            }
            if let Some(page) = args.page {
                q.push(("page", page.to_string()));
            }
            Ok(ControlPlaneRequest {
                method: Method::GET,
                path: append_query(format!("/v1/git/repos/{repo}/issues/{number}/comments"), &q),
                body: None,
                action_name,
            })
        }
        VcsAction::IssueComment => {
            let number = require_number(args)?;
            let body = args
                .body
                .as_deref()
                .or(args.message.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("body or message required for issue_comment"))?;
            Ok(ControlPlaneRequest {
                method: Method::POST,
                path: format!("/v1/git/repos/{repo}/issues/{number}/comments"),
                body: Some(json!({ "body": body })),
                action_name,
            })
        }
        VcsAction::RefList => {
            let mut q = Vec::new();
            if let Some(prefix) = args.prefix.as_deref().filter(|s| !s.is_empty()) {
                q.push(("prefix", prefix.to_string()));
            }
            Ok(ControlPlaneRequest {
                method: Method::GET,
                path: append_query(format!("/v1/git/repos/{repo}/refs"), &q),
                body: None,
                action_name,
            })
        }
        VcsAction::RefDelete => {
            let git_ref = args
                .git_ref
                .as_deref()
                .or(args.target.as_deref())
                .or(args.branch.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("ref required for ref_delete"))?;
            Ok(ControlPlaneRequest {
                method: Method::DELETE,
                path: append_query(
                    format!("/v1/git/repos/{repo}/refs"),
                    &[("ref", git_ref.to_string())],
                ),
                body: None,
                action_name,
            })
        }
        _ => Err(anyhow!("{} is not a /v1/git control-plane action", action_name)),
    }
}

// Porcelain sends ref updates to stdout. Omit the remote URL, which can
// contain credentials, and preserve the leading fast-forward status space.
fn push_updates(output: &str) -> String {
    output.lines().filter(|line| matches!(line.as_bytes(), [b' ' | b'*' | b'+' | b'=' | b'-' | b'!', b'\t', ..]))
        .collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn push_receipt_keeps_ref_status_without_remote_url() {
        let refs = "*\trefs/heads/a:refs/heads/a\t[new branch]\n \ta:a\t123..456\n=\tb:b\t[up to date]";
        assert_eq!(super::push_updates(&format!("To https://example.invalid\n{refs}\nDone\n")), refs);
    }

    #[test]
    fn test_vcs_action_parse() {
        let action: VcsAction = "status".parse().unwrap();
        assert_eq!(action, VcsAction::Status);
    }

    #[test]
    fn test_vcs_action_aliases() {
        assert_eq!("st".parse::<VcsAction>().unwrap(), VcsAction::Status);
        assert_eq!("co".parse::<VcsAction>().unwrap(), VcsAction::Checkout);
        assert_eq!("ci".parse::<VcsAction>().unwrap(), VcsAction::Commit);
    }

    #[test]
    fn test_control_plane_action_parsing_and_schema_enum() {
        let expected = [
            ("pr_list", "pr-list", VcsAction::PrList),
            ("pr_get", "pr-get", VcsAction::PrGet),
            ("pr_open", "pr-open", VcsAction::PrOpen),
            ("pr_update", "pr-update", VcsAction::PrUpdate),
            ("pr_close", "pr-close", VcsAction::PrClose),
            ("pr_reopen", "pr-reopen", VcsAction::PrReopen),
            ("pr_merge", "pr-merge", VcsAction::PrMerge),
            ("pr_diff", "pr-diff", VcsAction::PrDiff),
            ("pr_comments", "pr-comments", VcsAction::PrComments),
            ("pr_comment", "pr-comment", VcsAction::PrComment),
            ("pr_reviews", "pr-reviews", VcsAction::PrReviews),
            ("pr_review", "pr-review", VcsAction::PrReview),
            ("issue_list", "issue-list", VcsAction::IssueList),
            ("issue_get", "issue-get", VcsAction::IssueGet),
            ("issue_open", "issue-open", VcsAction::IssueOpen),
            ("issue_update", "issue-update", VcsAction::IssueUpdate),
            ("issue_close", "issue-close", VcsAction::IssueClose),
            ("issue_reopen", "issue-reopen", VcsAction::IssueReopen),
            ("issue_comments", "issue-comments", VcsAction::IssueComments),
            ("issue_comment", "issue-comment", VcsAction::IssueComment),
            ("ref_list", "ref-list", VcsAction::RefList),
            ("ref_delete", "ref-delete", VcsAction::RefDelete),
        ];

        let schema = GitToolDefinition::schema();
        let enum_vals: Vec<&str> = schema["inputSchema"]["properties"]["action"]["enum"]
            .as_array()
            .expect("action enum array")
            .iter()
            .filter_map(Value::as_str)
            .collect();

        for (snake, kebab, variant) in expected {
            assert_eq!(snake.parse::<VcsAction>().unwrap(), variant);
            assert_eq!(kebab.parse::<VcsAction>().unwrap(), variant);
            assert!(variant.is_control_plane());
            assert_eq!(variant.as_str(), snake);
            assert!(
                enum_vals.contains(&snake),
                "schema action enum missing {snake}"
            );
        }
    }

    #[test]
    fn test_control_plane_request_construction() {
        let base_args = GitToolArgs {
            repo: Some("hanzoai/mcp.git".into()),
            number: Some(42),
            title: Some("Add /v1/git control plane".into()),
            body: Some("Native PR/issue/ref actions".into()),
            head: Some("feat/git-cp".into()),
            base: Some("main".into()),
            state: Some("open".into()),
            event: Some("APPROVE".into()),
            git_ref: Some("refs/heads/stale/branch".into()),
            ..Default::default()
        };

        let r = build_control_plane_request(&VcsAction::PrList, &base_args).unwrap();
        assert_eq!(r.method, Method::GET);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/pulls?state=open&base=main&head=feat%2Fgit-cp");

        let r = build_control_plane_request(&VcsAction::PrGet, &base_args).unwrap();
        assert_eq!(r.method, Method::GET);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/pulls/42");

        let r = build_control_plane_request(&VcsAction::PrOpen, &base_args).unwrap();
        assert_eq!(r.method, Method::POST);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/pulls");
        assert_eq!(r.body.as_ref().unwrap()["head"], "feat/git-cp");

        let r = build_control_plane_request(&VcsAction::PrUpdate, &base_args).unwrap();
        assert_eq!(r.method, Method::PATCH);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/pulls/42");

        let r = build_control_plane_request(&VcsAction::PrClose, &base_args).unwrap();
        assert_eq!(r.method, Method::POST);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/pulls/42/close");

        let r = build_control_plane_request(&VcsAction::PrReopen, &base_args).unwrap();
        assert_eq!(r.method, Method::POST);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/pulls/42/reopen");

        let r = build_control_plane_request(&VcsAction::PrMerge, &base_args).unwrap();
        assert_eq!(r.method, Method::POST);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/pulls/42/merge");

        let r = build_control_plane_request(&VcsAction::PrDiff, &base_args).unwrap();
        assert_eq!(r.method, Method::GET);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/pulls/42/diff");

        let r = build_control_plane_request(&VcsAction::PrComments, &base_args).unwrap();
        assert_eq!(r.method, Method::GET);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/pulls/42/comments");

        let r = build_control_plane_request(&VcsAction::PrComment, &base_args).unwrap();
        assert_eq!(r.method, Method::POST);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/pulls/42/comments");

        let del_args = GitToolArgs {
            repo: Some("mcp".into()),
            number: Some(42),
            comment_id: Some("cmt_9".into()),
            delete: Some(true),
            ..Default::default()
        };
        let r = build_control_plane_request(&VcsAction::PrComment, &del_args).unwrap();
        assert_eq!(r.method, Method::DELETE);
        assert_eq!(r.path, "/v1/git/repos/mcp/pulls/42/comments?id=cmt_9");

        let r = build_control_plane_request(&VcsAction::PrReviews, &base_args).unwrap();
        assert_eq!(r.method, Method::GET);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/pulls/42/reviews");

        let r = build_control_plane_request(&VcsAction::PrReview, &base_args).unwrap();
        assert_eq!(r.method, Method::POST);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/pulls/42/reviews");
        assert_eq!(r.body.as_ref().unwrap()["event"], "APPROVE");

        let r = build_control_plane_request(&VcsAction::IssueList, &base_args).unwrap();
        assert_eq!(r.method, Method::GET);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/issues?state=open");

        let r = build_control_plane_request(&VcsAction::IssueGet, &base_args).unwrap();
        assert_eq!(r.method, Method::GET);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/issues/42");

        let r = build_control_plane_request(&VcsAction::IssueOpen, &base_args).unwrap();
        assert_eq!(r.method, Method::POST);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/issues");

        let r = build_control_plane_request(&VcsAction::IssueUpdate, &base_args).unwrap();
        assert_eq!(r.method, Method::PATCH);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/issues/42");

        let r = build_control_plane_request(&VcsAction::IssueClose, &base_args).unwrap();
        assert_eq!(r.method, Method::POST);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/issues/42/close");

        let r = build_control_plane_request(&VcsAction::IssueReopen, &base_args).unwrap();
        assert_eq!(r.method, Method::POST);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/issues/42/reopen");

        let r = build_control_plane_request(&VcsAction::IssueComments, &base_args).unwrap();
        assert_eq!(r.method, Method::GET);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/issues/42/comments");

        let r = build_control_plane_request(&VcsAction::IssueComment, &base_args).unwrap();
        assert_eq!(r.method, Method::POST);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/issues/42/comments");

        let r = build_control_plane_request(&VcsAction::RefList, &base_args).unwrap();
        assert_eq!(r.method, Method::GET);
        assert_eq!(r.path, "/v1/git/repos/hanzoai/mcp/refs");

        let r = build_control_plane_request(&VcsAction::RefDelete, &base_args).unwrap();
        assert_eq!(r.method, Method::DELETE);
        assert_eq!(
            r.path,
            "/v1/git/repos/hanzoai/mcp/refs?ref=refs%2Fheads%2Fstale%2Fbranch"
        );
    }

    async fn spawn_mock_git_api(
        status: &'static str,
        content_type: &'static str,
        response_body: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let n = socket.read(&mut buf).await.unwrap();
            let raw = String::from_utf8_lossy(&buf[..n]).to_string();
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                response_body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
            raw
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn test_wire_pr_open_sends_auth_and_json_payload() {
        let (base_url, handle) = spawn_mock_git_api(
            "201 Created",
            "application/json",
            r#"{"number":7,"state":"open","title":"Ship /v1/git"}"#,
        )
        .await;
        let tool = GitTool::with_api(HanzoApi::with(
            base_url,
            Some("sk-test-git-token".into()),
            None,
            None,
        ));

        let out = tool
            .execute(GitToolArgs {
                action: Some("pr_open".into()),
                repo: Some("widgets".into()),
                title: Some("Ship /v1/git".into()),
                head: Some("feat/git-cp".into()),
                base: Some("main".into()),
                body: Some("Control-plane PR".into()),
                ..Default::default()
            })
            .await
            .unwrap();

        assert_eq!(out["ok"], true);
        assert_eq!(out["data"]["number"], 7);
        assert_eq!(out["meta"]["action"], "pr_open");

        let raw_req = handle.await.unwrap();
        assert!(raw_req.starts_with("POST /v1/git/repos/widgets/pulls HTTP/1.1\r\n"));
        assert!(
            raw_req
                .to_ascii_lowercase()
                .contains("authorization: bearer sk-test-git-token"),
            "missing bearer header: {raw_req}"
        );
        assert!(raw_req.contains("\"head\":\"feat/git-cp\""));
    }

    #[tokio::test]
    async fn test_wire_pr_diff_handles_plain_text_response() {
        let (base_url, handle) = spawn_mock_git_api(
            "200 OK",
            "text/plain",
            "diff --git a/README.md b/README.md\n+hello\n",
        )
        .await;
        let tool = GitTool::with_api(HanzoApi::with(
            base_url,
            Some("sk-test-diff".into()),
            None,
            None,
        ));

        let out = tool
            .execute(GitToolArgs {
                action: Some("pr_diff".into()),
                repo: Some("widgets".into()),
                number: Some(4),
                ..Default::default()
            })
            .await
            .unwrap();

        assert_eq!(out["ok"], true);
        assert!(out["data"]["diff"].as_str().unwrap().contains("+hello"));
        let raw_req = handle.await.unwrap();
        assert!(raw_req.starts_with("GET /v1/git/repos/widgets/pulls/4/diff HTTP/1.1\r\n"));
    }

    #[tokio::test]
    async fn test_wire_ref_delete_encodes_query_and_handles_204() {
        let (base_url, handle) = spawn_mock_git_api("204 No Content", "text/plain", "").await;
        let tool = GitTool::with_api(HanzoApi::with(
            base_url,
            Some("sk-test-ref".into()),
            None,
            None,
        ));

        let out = tool
            .execute(GitToolArgs {
                action: Some("ref_delete".into()),
                repo: Some("widgets".into()),
                git_ref: Some("refs/heads/tmp/old".into()),
                ..Default::default()
            })
            .await
            .unwrap();

        assert_eq!(out["ok"], true);
        assert_eq!(out["data"]["status"], 204);
        let raw_req = handle.await.unwrap();
        assert!(raw_req.starts_with(
            "DELETE /v1/git/repos/widgets/refs?ref=refs%2Fheads%2Ftmp%2Fold HTTP/1.1\r\n"
        ));
    }
}
