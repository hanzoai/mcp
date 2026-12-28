//! Bounded reads of the canonical research ledger. Organization context and
//! credentials are supplied by the existing IAM-aware API client.
use super::{
    envelope_err, envelope_ok, non_empty, refused, science, with_query, HanzoApi, Method,
    ResearchArgs, ToolResult, LIST_PAGE_SIZE, MAX_LIST_PAGES,
};
use serde_json::{json, Value};
use std::collections::HashSet;

fn attribution(run: &mut Value) {
    let declared = science::registration::declared(run);
    if let Some(row) = run.as_object_mut() {
        row.retain(|key, value| {
            matches!(
                key.as_str(),
                "id" | "project"
                    | "study"
                    | "benchmark"
                    | "system"
                    | "version"
                    | "kind"
                    | "agent_model"
                    | "agent_harness"
                    | "mcp_client"
                    | "experiment_group"
                    | "when"
                    | "ended"
                    | "completion"
                    | "checkpoint_sha256"
                    | "receipt_sha256"
            ) && value.as_str().is_some_and(|s| !s.is_empty())
        });
        if let Some(value) = declared {
            row.insert("scientist".into(), value);
        }
    }
}

pub(super) async fn read(
    api: &HanzoApi,
    action: &str,
    args: &ResearchArgs,
    mut filters: Vec<(&str, String)>,
) -> ToolResult {
    let fail = |code: &str, msg: &str| ToolResult::ok(envelope_err("research", action, code, msg));
    let report = action == "scientists";
    let study = non_empty(&args.study).or_else(|| non_empty(&args.study_id));
    let benchmark = non_empty(&args.benchmark);
    if report
        && (study.is_none()
            || benchmark.is_none()
            || args.cursor.is_some()
            || args.view.is_some()
            || args.limit.is_some())
    {
        return fail(
            "INVALID_ARGS",
            "scientists requires a study and benchmark, without cursor, view or limit",
        );
    }
    if args.study.is_some()
        && args.study_id.is_some()
        && non_empty(&args.study) != non_empty(&args.study_id)
    {
        return fail("INVALID_ARGS", "study and study_id must agree");
    }
    for (key, value) in [
        ("key", &args.key),
        ("candidate", &args.candidate),
        ("metric", &args.metric),
        ("category", &args.category),
        ("since", &args.since),
        ("until", &args.until),
    ] {
        if let Some(v) = value {
            if v.trim().is_empty() {
                return fail("INVALID_ARGS", "empty Science filter");
            }
            filters.push((key, v.trim().to_owned()));
        }
    }
    let minimal = match args.view.as_deref() {
        Some("attribution") => true,
        Some("summary") => {
            filters.push(("view", "summary".into()));
            false
        }
        None => false,
        _ => return fail("INVALID_ARGS", "view must be summary or attribution"),
    };
    let size = args.page_size.unwrap_or(LIST_PAGE_SIZE);
    if !(1..=LIST_PAGE_SIZE).contains(&size) {
        return fail("INVALID_ARGS", "page_size must be 1–200");
    }
    let size = size as usize;
    let limit = if report {
        size * MAX_LIST_PAGES
    } else {
        args.limit
            .unwrap_or(if args.page_size.is_some() { size } else { 100 })
    };
    if !(1..=size * MAX_LIST_PAGES).contains(&limit) {
        return fail(
            "INVALID_ARGS",
            "limit must be positive and fit in 50 pages of up to 200 runs",
        );
    }
    let mut cursor = args.cursor.clone();
    let mut cursors = HashSet::new();
    let mut ids = HashSet::new();
    let mut total = None;
    let mut rows = Vec::new();
    for _ in 0..MAX_LIST_PAGES {
        let requested = size.min(limit - rows.len());
        let mut params = filters.clone();
        params.push(("limit", requested.to_string()));
        if let Some(c) = &cursor {
            if c.trim().is_empty() || !cursors.insert(c.clone()) {
                return fail("INVALID_ARGS", "invalid or repeated Science cursor");
            }
            params.push(("cursor", c.clone()));
        }
        let path = with_query("/v1/research/runs", &params);
        let mut page = match api.call(Method::GET, &path, None, &[]).await {
            Ok(reply) => reply.body,
            Err(e) => {
                return refused("research", action, &e)
                    .unwrap_or_else(|| fail("UPSTREAM", &e.to_string()))
            }
        };
        let Some(matched) = page["total"].as_u64() else {
            return fail("INCOMPLETE", "missing Science run total");
        };
        if *total.get_or_insert(matched) != matched {
            return fail(
                "INCOMPLETE",
                "listing changed while paging. Retry the query.",
            );
        }
        cursor = match page.get("next") {
            None => None,
            Some(Value::String(s)) if !s.trim().is_empty() && !cursors.contains(s) => {
                Some(s.clone())
            }
            _ => return fail("INCOMPLETE", "invalid or repeated Science cursor"),
        };
        let Some(data) = page["data"].as_array_mut() else {
            return fail("INCOMPLETE", "missing Science run data");
        };
        if data.len() > requested || (data.is_empty() && cursor.is_some()) {
            return fail("INCOMPLETE", "invalid Science page size");
        }
        for mut run in data.drain(..) {
            let Some(id) = run["id"].as_str().filter(|v| !v.is_empty()) else {
                return fail("INCOMPLETE", "missing run ID");
            };
            let project = run["project"].as_str().unwrap_or_default();
            if !ids.insert((project.to_owned(), id.to_owned())) {
                return fail("INCOMPLETE", "duplicate Science run while paging");
            }
            if minimal {
                attribution(&mut run);
            }
            rows.push(run);
        }
        if rows.len() as u64 > matched
            || (cursor.is_none() && args.cursor.is_none() && rows.len() as u64 != matched)
        {
            return fail("INCOMPLETE", "inconsistent Science total or missing cursor");
        }
        if cursor.is_none() || rows.len() == limit {
            let data = if minimal {
                let mut result = json!({"data":rows,"total":matched});
                if let Some(next) = cursor {
                    result["next"] = Value::String(next);
                }
                result
            } else {
                page["data"] = Value::Array(rows);
                page
            };
            let out = if let (true, Some(study), Some(benchmark)) = (report, study, benchmark) {
                match science::report(&data, study, benchmark) {
                    Ok(value) => value,
                    Err(e) => return fail("INCOMPLETE", &e),
                }
            } else {
                data
            };
            return ToolResult::ok(envelope_ok("research", action, out));
        }
    }
    fail(
        "INCOMPLETE",
        "Science page cap reached. Narrow the project or time range.",
    )
}
