use super::*;

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "get",
    "has", "have", "i", "in", "is", "it", "me", "my", "of", "on", "or", "our", "please", "show",
    "that", "the", "this", "to", "use", "using", "want", "we", "what", "when", "where", "which",
    "with", "you", "your",
];

fn stop_set() -> &'static HashSet<&'static str> {
    static SET: Lazy<HashSet<&'static str>> = Lazy::new(|| STOP_WORDS.iter().copied().collect());
    &SET
}

fn words(s: &str) -> Vec<String> {
    // Split camelCase, then tokenize non-alphanumeric
    let mut expanded = String::with_capacity(s.len() + 8);
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if i > 0 && chars[i - 1].is_ascii_lowercase() && c.is_ascii_uppercase() {
            expanded.push(' ');
        }
        expanded.push(c);
    }
    let stops = stop_set();
    expanded
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() > 1 && !stops.contains(w))
        .map(str::to_string)
        .collect()
}

fn bm25(query: &[String], docs: &[Vec<String>]) -> Vec<f64> {
    let n = docs.len() as f64;
    if docs.is_empty() {
        return Vec::new();
    }
    let avg = docs.iter().map(|d| d.len() as f64).sum::<f64>() / n.max(1.0);
    let avg = if avg <= 0.0 { 1.0 } else { avg };
    let mut df: HashMap<&str, usize> = HashMap::new();
    for d in docs {
        let uniq: HashSet<&str> = d.iter().map(String::as_str).collect();
        for w in uniq {
            *df.entry(w).or_insert(0) += 1;
        }
    }
    let uniq_q: BTreeSet<&str> = query.iter().map(String::as_str).collect();
    docs.iter()
        .map(|d| {
            let mut score = 0.0;
            for &w in &uniq_q {
                let f = d.iter().filter(|x| x.as_str() == w).count() as f64;
                if f == 0.0 {
                    continue;
                }
                let k = *df.get(w).unwrap_or(&0) as f64;
                score += (1.0 + (n - k + 0.5) / (k + 0.5)).ln() * (f * 2.2)
                    / (f + 1.2 * (0.25 + 0.75 * (d.len() as f64) / avg));
            }
            score
        })
        .collect()
}

pub(super) fn run_tool_select(tool: &str, params: &Value) -> Result<ToolResult> {
    let Some(task) = params
        .get("task")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(ToolResult::ok(envelope_err(
            tool,
            "tool_select",
            "INVALID_ARGS",
            "task required (string)",
        )));
    };
    let Some(tools) = params
        .get("tools")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    else {
        return Ok(ToolResult::ok(envelope_err(
            tool,
            "tool_select",
            "INVALID_ARGS",
            "tools required: array with at least 1 tool",
        )));
    };
    for t in tools {
        if t.get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .is_none()
        {
            return Ok(ToolResult::ok(envelope_err(
                tool,
                "tool_select",
                "INVALID_ARGS",
                "every tool must have a non-empty string name",
            )));
        }
    }
    let said: HashSet<String> = task
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '.' && c != '-')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let named_indices: Vec<usize> = tools
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let n = t["name"].as_str().unwrap_or("").to_lowercase();
            said.contains(&n).then_some(i)
        })
        .collect();

    let docs: Vec<Vec<String>> = tools
        .iter()
        .map(|t| {
            let name_w = words(t["name"].as_str().unwrap_or(""));
            let desc_w = words(t.get("description").and_then(Value::as_str).unwrap_or(""));
            let param_str = t
                .get("parameters")
                .and_then(|p| p.get("properties"))
                .and_then(Value::as_object)
                .map(|props| {
                    props
                        .iter()
                        .map(|(k, v)| {
                            format!(
                                "{k} {}",
                                v.get("description").and_then(Value::as_str).unwrap_or("")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            let mut d = Vec::new();
            d.extend(name_w.clone());
            d.extend(name_w);
            d.extend(desc_w);
            d.extend(words(&param_str));
            d
        })
        .collect();

    let scores = bm25(&words(task), &docs);
    let mut ranked: Vec<(usize, String, f64, bool)> = tools
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let is_named = named_indices.len() == 1 && named_indices[0] == i;
            let s = (scores[i] * 10000.0).round() / 10000.0;
            (i, t["name"].as_str().unwrap_or("").to_string(), s, is_named)
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.3.cmp(&a.3)
            .then_with(|| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal))
    });
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, ranked.len() as u64) as usize;
    let top = &ranked[0];
    let abstained = !top.3 && top.2 == 0.0;
    let selected: Vec<Value> = ranked
        .iter()
        .take(limit)
        .map(|(_, name, score, _)| json!({ "name": name, "score": score }))
        .collect();

    Ok(ToolResult::ok(envelope_ok(
        tool,
        "tool_select",
        json!({
            "selected_tools": selected,
            "top_tool": if abstained { Value::Null } else { json!(top.1) },
            "source": if top.3 { "name" } else { "bm25" },
            "abstained": abstained,
            "reason": if abstained {
                "no tool shares a word with the task"
            } else if top.3 {
                "the task names this tool"
            } else {
                "highest BM25 score"
            }
        }),
    )))
}

pub(super) fn run_next_action(tool: &str, params: &Value) -> Result<ToolResult> {
    let Some(goal) = params
        .get("goal")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(ToolResult::ok(envelope_err(
            tool,
            "next_action",
            "INVALID_ARGS",
            "goal required (string)",
        )));
    };
    let Some(candidates) = params.get("candidates").and_then(Value::as_array) else {
        return Ok(ToolResult::ok(envelope_err(
            tool,
            "next_action",
            "INVALID_ARGS",
            "candidates required (array)",
        )));
    };
    let open: Vec<&Value> = candidates
        .iter()
        .filter(|c| {
            c.is_object()
                && c.get("preconditions_satisfied").and_then(Value::as_bool) != Some(false)
        })
        .collect();
    if open.is_empty() {
        let why = if candidates.is_empty() {
            "no candidates"
        } else {
            "every candidate has unmet preconditions"
        };
        return Ok(ToolResult::ok(envelope_ok(
            tool,
            "next_action",
            json!({ "action": null, "abstained": true, "source": "none", "reason": why }),
        )));
    }
    let met: Vec<&Value> = open
        .iter()
        .copied()
        .filter(|c| c.get("preconditions_satisfied").and_then(Value::as_bool) == Some(true))
        .collect();
    if open.len() == 1 || met.len() == 1 {
        let picked = if met.len() == 1 { met[0] } else { open[0] };
        let why = if met.len() == 1 {
            "the only candidate whose preconditions are met"
        } else {
            "the only candidate left"
        };
        return Ok(ToolResult::ok(envelope_ok(
            tool,
            "next_action",
            json!({ "action": picked, "abstained": false, "source": "single", "reason": why }),
        )));
    }
    let ctx = match params.get("state") {
        Some(Value::String(s)) => s.clone(),
        Some(v) if !v.is_null() => v.to_string(),
        _ => String::new(),
    };
    let docs: Vec<Vec<String>> = open
        .iter()
        .map(|c| {
            let mut d = words(c.get("tool").and_then(Value::as_str).unwrap_or(""));
            d.extend(words(
                c.get("description").and_then(Value::as_str).unwrap_or(""),
            ));
            if let Some(p) = c.get("parameters") {
                d.extend(words(&p.to_string()));
            }
            d
        })
        .collect();
    let scores = bm25(&words(&format!("{goal} {ctx}")), &docs);
    let mut ranked: Vec<(&Value, f64)> = open.into_iter().zip(scores).collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    if ranked[0].1 == 0.0 {
        return Ok(ToolResult::ok(envelope_ok(
            tool,
            "next_action",
            json!({ "action": null, "abstained": true, "source": "none", "reason": "no candidate shares a word with the goal" }),
        )));
    }
    if (ranked[1].1 - ranked[0].1).abs() < 1e-12 {
        let a = ranked[0]
            .0
            .get("action_id")
            .and_then(Value::as_str)
            .unwrap_or("a");
        let b = ranked[1]
            .0
            .get("action_id")
            .and_then(Value::as_str)
            .unwrap_or("b");
        return Ok(ToolResult::ok(envelope_ok(
            tool,
            "next_action",
            json!({ "action": null, "abstained": true, "source": "none", "reason": format!("tie between {a} and {b}") }),
        )));
    }
    let mut score_map = BTreeMap::new();
    for (c, s) in &ranked {
        if let Some(id) = c.get("action_id").and_then(Value::as_str) {
            score_map.insert(id.to_string(), (s * 10000.0).round() / 10000.0);
        }
    }
    Ok(ToolResult::ok(envelope_ok(
        tool,
        "next_action",
        json!({
            "action": ranked[0].0,
            "abstained": false,
            "source": "bm25",
            "reason": "highest BM25 score",
            "scores": score_map,
        }),
    )))
}
