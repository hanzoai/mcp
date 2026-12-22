use super::*;

impl ResearchTool {
    pub(super) async fn call_json(
        &self,
        action: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
        idempotency_key: Option<&str>,
    ) -> ToolResult {
        let mut headers: Vec<(&str, String)> = Vec::new();
        if let Some(key) = idempotency_key {
            if method != Method::GET {
                headers.push(("Idempotency-Key", key.to_string()));
            }
        }
        match self.api.call(method, path, body, &headers).await {
            Ok(answer) => ToolResult::ok(envelope_ok("research", action, answer.body)),
            Err(e) => refused("research", action, &e).unwrap_or_else(|| {
                ToolResult::ok(envelope_err("research", action, "UPSTREAM", e.to_string()))
            }),
        }
    }

    pub(super) async fn execute_candidates(&self, args: &ResearchArgs) -> ToolResult {
        let sub = non_empty(&args.subaction)
            .map(str::to_lowercase)
            .unwrap_or_default();
        let idem = non_empty(&args.idempotency_key);

        let mut cparams: Vec<(&str, String)> = Vec::new();
        if let Some(v) = non_empty(&args.project) {
            cparams.push(("project", v.to_string()));
        }
        if let Some(v) = non_empty(&args.family) {
            cparams.push(("family", v.to_string()));
        }
        if let Some(v) = non_empty(&args.benchmark) {
            cparams.push(("benchmark", v.to_string()));
        }
        if let Some(v) = non_empty(&args.system) {
            cparams.push(("system", v.to_string()));
        }

        match sub.as_str() {
            "" | "list" => {
                if sub.is_empty() && args.body.is_some() {
                    return self
                        .call_json(
                            "candidates",
                            Method::POST,
                            "/v1/research/candidates",
                            args.body.clone(),
                            idem,
                        )
                        .await;
                }
                if let Some(v) = non_empty(&args.id) {
                    cparams.push(("id", v.to_string()));
                }
                let base = if args.frontier == Some(true) {
                    "/v1/research/candidates/frontier"
                } else {
                    "/v1/research/candidates"
                };
                let path = with_query(base, &cparams);
                self.call_json("candidates", Method::GET, &path, None, None)
                    .await
            }

            "frontier" => {
                let path = with_query("/v1/research/candidates/frontier", &cparams);
                self.call_json("candidates", Method::GET, &path, None, None)
                    .await
            }

            "create" => {
                let Some(payload) = args.body.clone().filter(|v| v.is_object()) else {
                    return ToolResult::ok(envelope_err(
                        "research",
                        "candidates",
                        "INVALID_ARGS",
                        "body object required for candidates create",
                    ));
                };
                self.call_json(
                    "candidates",
                    Method::POST,
                    "/v1/research/candidates",
                    Some(payload),
                    idem,
                )
                .await
            }

            "qualify" | "retract" => {
                let Some(id) = non_empty(&args.id) else {
                    return ToolResult::ok(envelope_err(
                        "research",
                        "candidates",
                        "INVALID_ARGS",
                        format!("id required for candidates {sub}"),
                    ));
                };
                let path = format!("/v1/research/candidates/{}/{sub}", encode_component(id));
                let payload = args.body.clone().unwrap_or_else(|| json!({}));
                self.call_json("candidates", Method::POST, &path, Some(payload), idem)
                    .await
            }

            other => ToolResult::ok(envelope_err(
                "research",
                "candidates",
                "INVALID_ARGS",
                super::super::no_verb("candidates", other, CANDIDATES_VERBS, CANDIDATES_MEANT),
            )),
        }
    }

    pub(super) async fn execute_correlate(&self, args: &ResearchArgs) -> ToolResult {
        let mut q: Vec<(&str, String)> = Vec::new();
        for (k, v) in [
            ("project", non_empty(&args.project)),
            ("experiment_group", non_empty(&args.experiment_group)),
            ("benchmark", non_empty(&args.benchmark)),
            (
                "study",
                non_empty(&args.study).or_else(|| non_empty(&args.study_id)),
            ),
            ("metric", non_empty(&args.metric)),
            ("category", non_empty(&args.category)),
            ("agent_model", non_empty(&args.agent_model)),
            ("agent_harness", non_empty(&args.agent_harness)),
            ("mcp_client", non_empty(&args.mcp_client)),
            ("completion", non_empty(&args.completion)),
            ("baseline_model", non_empty(&args.baseline_model)),
            ("baseline_harness", non_empty(&args.baseline_harness)),
            ("source", non_empty(&args.source)),
        ] {
            if let Some(val) = v {
                q.push((k, val.to_string()));
            }
        }
        let path = with_query("/v1/research/correlate", &q);
        self.call_json("correlate", Method::GET, &path, None, None)
            .await
    }

    pub(super) async fn execute_compare(&self, args: &ResearchArgs) -> ToolResult {
        let a = non_empty(&args.baseline);
        let b = non_empty(&args.candidate);

        let (Some(a), Some(b)) = (a, b) else {
            return ToolResult::ok(envelope_err(
                "research",
                "compare",
                "INVALID_ARGS",
                "baseline and candidate required for compare",
            ));
        };

        let mut q = vec![("a", a.to_string()), ("b", b.to_string())];
        if let Some(p) = non_empty(&args.project) {
            q.push(("project", p.to_string()));
        }
        let path = with_query("/v1/research/compare", &q);
        self.call_json("compare", Method::GET, &path, None, None)
            .await
    }

    /// The device id a machine `raw` names for a queue: ids and `any` pass through, a name is
    /// looked up in `/v1/devices`. The error is the finished envelope.
    pub(super) async fn machine_id(
        &self,
        action: &str,
        raw: &str,
    ) -> std::result::Result<String, ToolResult> {
        if !queue_view::needs_lookup(raw) {
            return Ok(raw.to_string());
        }
        let body = match self.api.call(Method::GET, DEVICES_PATH, None, &[]).await {
            Ok(answer) => answer.body,
            Err(e) => {
                return Err(refused("research", action, &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err("research", action, "UPSTREAM", e.to_string()))
                }))
            }
        };
        let rows = match &body {
            Value::Array(rows) => rows.clone(),
            other => ["devices", "data"]
                .iter()
                .find_map(|k| other.get(*k).and_then(Value::as_array).cloned())
                .unwrap_or_default(),
        };
        queue_view::resolve_machine(raw, &rows)
            .map_err(|msg| ToolResult::ok(envelope_err("research", action, "INVALID_ARGS", msg)))
    }

    /// Pick an endpoint on the first collection GET only. Never migrate a
    /// partially read queue, replay a write or infer absence from a failed read.
    pub(super) async fn activity_page(
        &self,
        path: &'static str,
        query: &[(&str, String)],
        allow_worker: bool,
    ) -> Result<(&'static str, Value)> {
        let primary = with_query(path, query);
        match self.api.call(Method::GET, &primary, None, &[]).await {
            Ok(a) => Ok((path, a.body)),
            Err(e)
                if path == FLOW_ACTIVITIES_PATH
                    && allow_worker
                    && e.to_string().starts_with("404:") =>
            {
                let fallback = with_query(WORKER_ACTIVITIES_READ, query);
                let a = self
                    .api
                    .call(Method::GET, &fallback, None, &[])
                    .await
                    .map_err(collection_error)?;
                Ok((WORKER_ACTIVITIES_READ, a.body))
            }
            Err(e) => Err(collection_error(e)),
        }
    }

    pub(super) async fn list_all(
        &self,
        allow_worker: bool,
    ) -> Result<(&'static str, Vec<Value>, bool)> {
        let mut path = FLOW_ACTIVITIES_PATH;
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        for i in 0..MAX_LIST_PAGES {
            let mut q = vec![("pageSize", LIST_PAGE_SIZE.to_string())];
            if let Some(c) = &cursor {
                q.push(("cursor", c.clone()));
            }
            let (served, page) = self.activity_page(path, &q, allow_worker && i == 0).await?;
            path = served;
            let next = queue_view::checked_page(&page)?;
            out.extend(queue_view::compact_page(page)?);
            let Some(next) = next else {
                return Ok((path, out, false));
            };
            if !seen.insert(next.clone()) {
                break;
            }
            cursor = Some(next);
        }
        Ok((path, out, true))
    }

    // Read the filtered series exactly once. Pages are ordered by project and
    // run ID, so the first page is not a recent or representative sample.
    pub(super) async fn execute_scientists(&self, args: &ResearchArgs) -> ToolResult {
        let fail = |code: &str, message: &str| {
            ToolResult::ok(envelope_err("research", "scientists", code, message))
        };
        let (Some(study), Some(benchmark)) =
            (non_empty(&args.study_id), non_empty(&args.benchmark))
        else {
            return fail("INVALID_ARGS", "study_id and benchmark required");
        };
        if args.limit.is_some()
            || args.page_size.is_some()
            || args.cursor.is_some()
            || args.view.is_some()
        {
            return fail(
                "INVALID_ARGS",
                "scientists needs an entire study and benchmark",
            );
        }
        let mut query = vec![
            ("benchmark", benchmark.to_owned()),
            ("study", study.to_owned()),
            ("limit", "200".into()),
        ];
        if let Some(project) = non_empty(&args.project) {
            query.push(("project", project.to_owned()));
        }
        let mut pages = run_pages::RunPages::default();
        let mut rows = Vec::new();
        let base = query.len();
        loop {
            let path = with_query("/v1/research/runs", &query);
            let body = match self.api.call(Method::GET, &path, None, &[]).await {
                Ok(reply) => reply.body,
                Err(e) => {
                    return refused("research", "scientists", &e)
                        .unwrap_or_else(|| fail("UPSTREAM", &e.to_string()))
                }
            };
            let (batch, next) = match pages.take(body, false) {
                Ok(page) => page,
                Err(e) => return fail("INCOMPLETE", e),
            };
            for mut row in batch {
                if row["study"] != study
                    || row["benchmark"] != benchmark
                    || non_empty(&args.project).is_some_and(|p| row["project"] != p)
                {
                    return fail(
                        "INCOMPLETE",
                        "run outside requested study, benchmark or project",
                    );
                }
                if let Some(obj) = row.as_object_mut() {
                    obj.remove("prompt");
                    obj.remove("notes");
                }
                rows.push(row);
            }
            let Some(cursor) = next else { break };
            query.truncate(base);
            query.push(("cursor", cursor));
        }
        let mut body = json!({"total":rows.len()});
        body["data"] = Value::Array(rows);
        match science::report(&body, study, benchmark) {
            Ok(v) => ToolResult::ok(envelope_ok("research", "scientists", v)),
            Err(e) => fail("INCOMPLETE", &e),
        }
    }

    pub(super) async fn execute_status(&self, args: &ResearchArgs) -> ToolResult {
        let Some(id) = non_empty(&args.id)
            .or_else(|| non_empty(&args.run_id))
            .or_else(|| non_empty(&args.study_id))
            .or_else(|| non_empty(&args.study))
        else {
            return ToolResult::ok(envelope_err(
                "research",
                "status",
                "INVALID_ARGS",
                "id required",
            ));
        };
        let mut q = vec![("id", id.to_string())];
        if let Some(p) = non_empty(&args.project) {
            q.push(("project", p.to_string()));
        }

        // 1. Run lookup (/v1/research/runs?id=<id>; unwraps `upstream` if present)
        match self.api.get("/v1/research/runs", &q).await {
            Ok(b) if has_matching_record(&b, id) => {
                return ToolResult::ok(envelope_ok(
                    "research",
                    "status",
                    tag_status_kind(b, "run", id),
                ));
            }
            Ok(_) => {}
            Err(e) if is_not_found_err(&e) => {}
            Err(e) => {
                return refused("research", "status", &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err(
                        "research",
                        "status",
                        "UPSTREAM",
                        e.to_string(),
                    ))
                });
            }
        }

        // 2a. Study lookup (Research plane: /v1/research/studies?id=<id>)
        match self.api.get("/v1/research/studies", &q).await {
            Ok(b) if has_matching_record(&b, id) => {
                return ToolResult::ok(envelope_ok(
                    "research",
                    "status",
                    tag_status_kind(b, "study", id),
                ));
            }
            Ok(_) => {}
            Err(e) if is_not_found_err(&e) => {}
            Err(e) => {
                return refused("research", "status", &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err(
                        "research",
                        "status",
                        "UPSTREAM",
                        e.to_string(),
                    ))
                });
            }
        }

        // 2b. Study lookup (Science plane: /v1/science/studies/{id})
        let mut science_q: Vec<(&str, String)> = Vec::new();
        if let Some(p) = non_empty(&args.project) {
            science_q.push(("project", p.to_string()));
        }
        let science_study_path = with_query(
            &format!("/v1/science/studies/{}", encode_component(id)),
            &science_q,
        );
        match self
            .api
            .call(Method::GET, &science_study_path, None, &[])
            .await
        {
            Ok(ans) if has_matching_record(&ans.body, id) => {
                return ToolResult::ok(envelope_ok(
                    "research",
                    "status",
                    tag_status_kind(ans.body, "study", id),
                ));
            }
            Ok(_) => {}
            Err(e) if is_not_found_err(&e) => {}
            Err(e) => {
                return refused("research", "status", &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err(
                        "research",
                        "status",
                        "UPSTREAM",
                        e.to_string(),
                    ))
                });
            }
        }

        // 3. GPU job lookup: by activity id, or by run id; a summary unless `full`
        let explicit_run_id = non_empty(&args.id).and_then(|_| non_empty(&args.run_id));
        match self
            .on_job(Method::GET, id, explicit_run_id, "", None, &[])
            .await
        {
            Ok(job) if has_matching_record(&job, id) => {
                let mut record = record_of(&job, id);
                let returned = record["execution"]["runId"]
                    .as_str()
                    .or_else(|| record["runId"].as_str())
                    .or_else(|| record["run_id"].as_str());
                if explicit_run_id.is_some_and(|run| returned != Some(run)) {
                    return ToolResult::ok(envelope_err(
                        "research",
                        "status",
                        "UPSTREAM",
                        "Science returned the wrong run id",
                    ));
                }
                queue_view::strip_lease(&mut record);
                let data = if args.full == Some(true) {
                    record
                } else {
                    queue_view::summary(&record, chrono::Utc::now(), false)
                };
                return ToolResult::ok(envelope_ok(
                    "research",
                    "status",
                    json!({ "kind": "job", "id": id, "data": data }),
                ));
            }
            Ok(_) => {
                return ToolResult::ok(envelope_err(
                    "research",
                    "status",
                    "UPSTREAM",
                    "Science returned the wrong job",
                ))
            }
            Err(e) if is_not_found_err(&e) => {}
            Err(e) => {
                return refused("research", "status", &e).unwrap_or_else(|| {
                    ToolResult::ok(envelope_err(
                        "research",
                        "status",
                        "UPSTREAM",
                        e.to_string(),
                    ))
                });
            }
        }

        ToolResult::ok(envelope_err(
            "research",
            "status",
            "NOT_FOUND",
            format!("no run, study, or job found for id {id:?}"),
        ))
    }
}
