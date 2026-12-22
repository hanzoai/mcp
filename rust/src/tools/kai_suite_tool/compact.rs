use super::*;

fn msg_text(msg: &Value) -> String {
    if let Some(s) = msg.get("content").and_then(Value::as_str) {
        return s.to_string();
    }
    if let Some(arr) = msg.get("content").and_then(Value::as_array) {
        return arr
            .iter()
            .filter_map(|p| p.as_str().or_else(|| p.get("text").and_then(Value::as_str)))
            .collect::<Vec<_>>()
            .join("\n");
    }
    String::new()
}

fn extract_error_sig(output: &str) -> Option<String> {
    let hits: Vec<&str> = output
        .lines()
        .filter(|l| {
            let lc = l.to_lowercase();
            lc.contains("error:")
                || lc.contains("failed")
                || lc.contains("panic")
                || lc.contains("exception")
                || lc.contains("cannot find")
                || lc.contains("syntaxerror")
        })
        .take(10)
        .collect();
    (!hits.is_empty()).then(|| hits.join("\n"))
}

pub(super) async fn run_compact(api: &HanzoApi, tool: &str, params: &Value) -> Result<ToolResult> {
    let Some(messages) = params.get("messages").and_then(Value::as_array) else {
        return Ok(ToolResult::ok(envelope_err(
            tool,
            "compact",
            "INVALID_ARGS",
            "messages array required",
        )));
    };
    if messages.is_empty() {
        return Ok(ToolResult::ok(envelope_ok(
            tool,
            "compact",
            json!({ "ok": true, "compacted_messages": [], "tokens_saved": 0 }),
        )));
    }
    let preserve_recent = params
        .get("preserve_recent")
        .and_then(Value::as_u64)
        .unwrap_or(4) as usize;
    let keep_threshold = params
        .get("keep_threshold")
        .and_then(Value::as_f64)
        .unwrap_or(0.5);
    let truncate_chars = params
        .get("truncate_chars")
        .and_then(Value::as_u64)
        .unwrap_or(400) as usize;
    let model = params.get("model").and_then(Value::as_str).unwrap_or("kai");

    let total = messages.len();
    let pinned_cutoff = total.saturating_sub(preserve_recent).max(1);

    let est_tokens = |chars: usize| if chars == 0 { 0 } else { chars.div_ceil(4) };
    let initial_chars: usize = messages
        .iter()
        .map(|m| {
            msg_text(m).len()
                + m.get("tool_calls")
                    .map(|tc| tc.to_string().len())
                    .unwrap_or(0)
        })
        .sum();
    let initial_tokens = est_tokens(initial_chars);

    struct Pair {
        call_idx: usize,
        res_idx: usize,
        tool_name: String,
        tool_input: Value,
        output: String,
        is_err: bool,
    }
    let mut call_map: HashMap<String, usize> = HashMap::new();
    let mut pairs: Vec<Pair> = Vec::new();
    for (i, m) in messages.iter().enumerate() {
        if let Some(tcs) = m.get("tool_calls").and_then(Value::as_array) {
            for tc in tcs {
                if let Some(id) = tc.get("id").and_then(Value::as_str) {
                    call_map.insert(id.to_string(), i);
                }
            }
        }
        if m.get("role").and_then(Value::as_str) == Some("tool") {
            if let Some(tc_id) = m.get("tool_call_id").and_then(Value::as_str) {
                if let Some(&call_idx) = call_map.get(tc_id) {
                    let call_msg = &messages[call_idx];
                    let matching = call_msg
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .and_then(|arr| {
                            arr.iter()
                                .find(|tc| tc.get("id").and_then(Value::as_str) == Some(tc_id))
                        });
                    let tool_name = matching
                        .and_then(|tc| tc.get("function"))
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    let tool_input = matching
                        .and_then(|tc| tc.get("function"))
                        .and_then(|f| f.get("arguments"))
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    let output = msg_text(m);
                    let lc = output.to_lowercase();
                    let is_err =
                        lc.contains("error") || lc.contains("fail") || lc.contains("panic");
                    pairs.push(Pair {
                        call_idx,
                        res_idx: i,
                        tool_name,
                        tool_input,
                        output,
                        is_err,
                    });
                }
            }
        }
    }

    let unpinned: Vec<&Pair> = pairs
        .iter()
        .filter(|p| p.call_idx > 0 && p.call_idx < pinned_cutoff)
        .collect();
    let mut prune: HashMap<usize, &'static str> = HashMap::new();

    let mut decided = false;
    if !unpinned.is_empty() && (api.has_key() || kai_base_override().is_some()) {
        let mut qs = Map::new();
        for (idx, p) in unpinned.iter().enumerate() {
            qs.insert(
                format!("keep_{idx}"),
                json!({
                    "type": "noul",
                    "instructions": format!("Does the result of tool '{}' contain indispensable facts (compiler errors, specific function signatures, unique file contents) that cannot be safely discarded?", p.tool_name),
                }),
            );
        }
        let task_text: String = msg_text(&messages[0]).chars().take(2000).collect();
        let summary = unpinned
            .iter()
            .enumerate()
            .map(|(idx, p)| {
                let inp: String = p.tool_input.to_string().chars().take(100).collect();
                format!(
                    "[{idx}] {}({inp}) -> {} ({} chars)",
                    p.tool_name,
                    if p.is_err { "ERROR" } else { "OK" },
                    p.output.len()
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let body = json!({
            "model": model,
            "state": { "task": task_text, "tool_history": summary },
            "questions": qs,
        });
        if let Ok(dec) = post_decisions(api, body).await {
            for (idx, p) in unpinned.iter().enumerate() {
                let p_keep = dec["answers"][format!("keep_{idx}")]["noul"]
                    .as_f64()
                    .unwrap_or(0.5);
                let act = if p.is_err {
                    "truncate"
                } else if p_keep >= keep_threshold {
                    "keep"
                } else if p_keep >= 0.25 {
                    "truncate"
                } else {
                    "drop"
                };
                prune.insert(p.res_idx, act);
            }
            decided = true;
        }
    }
    if !decided {
        for p in &unpinned {
            let act = if p.is_err || p.output.len() > 1000 {
                "truncate"
            } else {
                "keep"
            };
            prune.insert(p.res_idx, act);
        }
    }

    let mut compacted: Vec<Value> = Vec::with_capacity(messages.len());
    for (i, m) in messages.iter().enumerate() {
        match prune.get(&i).copied() {
            Some("drop") => {
                let mut c = m.clone();
                let id = m
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("call");
                c["content"] = json!(format!(
                    "[Tool result omitted: {id} completed successfully]"
                ));
                compacted.push(c);
            }
            Some("truncate") => {
                let raw = msg_text(m);
                let new_content = if let Some(sig) = extract_error_sig(&raw) {
                    format!(
                        "[Diagnostics retained verbatim]:\n{sig}\n[... {} chars omitted ...]",
                        raw.len().saturating_sub(sig.len())
                    )
                } else {
                    let head: String = raw.chars().take(truncate_chars).collect();
                    format!(
                        "{head}\n[... {} chars omitted ...]",
                        raw.len().saturating_sub(head.len())
                    )
                };
                let mut c = m.clone();
                c["content"] = json!(new_content);
                compacted.push(c);
            }
            _ => compacted.push(m.clone()),
        }
    }

    let final_chars: usize = compacted
        .iter()
        .map(|m| {
            msg_text(m).len()
                + m.get("tool_calls")
                    .map(|tc| tc.to_string().len())
                    .unwrap_or(0)
        })
        .sum();
    let final_tokens = est_tokens(final_chars);
    let saved = initial_tokens.saturating_sub(final_tokens);
    let pct = if initial_tokens > 0 {
        ((saved as f64 / initial_tokens as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };

    Ok(ToolResult::ok(envelope_ok(
        tool,
        "compact",
        json!({
            "ok": true,
            "compacted_messages": compacted,
            "metrics": {
                "initial_messages": total,
                "compacted_messages_count": compacted.len(),
                "estimated_tokens_before": initial_tokens,
                "estimated_tokens_after": final_tokens,
                "tokens_saved": saved,
                "savings_percentage": pct,
                "pruned_or_truncated_tool_calls": unpinned.len(),
            }
        }),
    )))
}
