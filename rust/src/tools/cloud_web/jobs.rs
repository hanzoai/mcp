use super::*;

impl ResearchTool {
    /// The server's own page, minus worker lease secrets, for explicit paging.
    pub(super) fn raw_page_query(args: &ResearchArgs) -> Option<Vec<(&'static str, String)>> {
        let mut q: Vec<(&'static str, String)> = Vec::new();
        if let Some(c) = non_empty(&args.cursor) {
            q.push(("cursor", c.to_string()));
        }
        if let Some(ps) = args.page_size {
            q.push(("pageSize", ps.to_string()));
        }
        (!q.is_empty()).then_some(q)
    }

    /// Call `{activities}/{id}/{runId}{tail}`. The run id is the caller's, else the
    /// activity id. Only a read can resolve a different run after a 404.
    pub(super) async fn on_job(
        &self,
        method: Method,
        id: &str,
        explicit_run: Option<&str>,
        tail: &str,
        body: Option<Value>,
        headers: &[(&str, String)],
    ) -> Result<Value> {
        let at = |path: &str, wf: &str, run: &str| {
            format!(
                "{path}/{}/{}{tail}",
                encode_component(wf),
                encode_component(run)
            )
        };
        let first = at(FLOW_ACTIVITIES_PATH, id, explicit_run.unwrap_or(id));
        match self
            .api
            .call(method.clone(), &first, body.clone(), headers)
            .await
        {
            Ok(a) => Ok(a.body),
            Err(e) if method == Method::GET && e.to_string().starts_with("404:") => {
                let (path, acts, truncated) = self.list_all(true).await?;
                let (wf, run) = if let Some(run) = explicit_run {
                    (id.to_owned(), run.to_owned())
                } else {
                    queue_view::resolve_run(&acts, id).ok_or_else(|| {
                        if truncated {
                            anyhow::anyhow!(
                                "job {id} not found in the first {} records; the listing is truncated, so it may exist",
                                acts.len()
                            )
                        } else {
                            anyhow::anyhow!("job {id} not found")
                        }
                    })?
                };
                let resolved = at(path, &wf, &run);
                if resolved == first {
                    return Err(e);
                }
                Ok(self.api.call(method, &resolved, body, headers).await?.body)
            }
            Err(e) => Err(e),
        }
    }

    /// `jobs`: the Science job queue. `list` (the default), `cancel`, `submit`.
    pub(super) async fn execute_jobs(
        &self,
        args: &ResearchArgs,
        prov: &AgentProvenance,
    ) -> ToolResult {
        const A: &str = "jobs";
        let sub = non_empty(&args.subaction)
            .map(str::to_lowercase)
            .unwrap_or_else(|| "list".to_string());
        let idem = non_empty(&args.idempotency_key);

        let upstream = |e: anyhow::Error| {
            refused("research", A, &e).unwrap_or_else(|| {
                ToolResult::ok(envelope_err("research", A, "UPSTREAM", e.to_string()))
            })
        };
        let invalid =
            |msg: String| ToolResult::ok(envelope_err("research", A, "INVALID_ARGS", msg));

        match sub.as_str() {
            "list" if Self::raw_page_query(args).is_some() => {
                if args.page_size == Some(0)
                    || args.limit.is_some()
                    || [
                        &args.target,
                        &args.status,
                        &args.study_id,
                        &args.study,
                        &args.queue,
                        &args.since,
                    ]
                    .iter()
                    .any(|value| non_empty(value).is_some())
                {
                    return invalid(
                        "raw pages require a positive page size and no compact list filters".into(),
                    );
                }
                let q = Self::raw_page_query(args).unwrap_or_default();
                match self.activity_page(FLOW_ACTIVITIES_PATH, &q, true).await {
                    Ok((_, mut body)) => match queue_view::checked_page(&body) {
                        Ok(_) => {
                            let rows = if body.is_array() {
                                body.as_array_mut()
                            } else {
                                body.get_mut("activities").and_then(Value::as_array_mut)
                            };
                            if let Some(rows) = rows {
                                rows.iter_mut().for_each(queue_view::strip_lease);
                            }
                            ToolResult::ok(envelope_ok("research", A, body))
                        }
                        Err(e) => upstream(e),
                    },
                    Err(e) => upstream(e),
                }
            }

            "list" => {
                let limit = args.limit.unwrap_or(20);
                let now = chrono::Utc::now();
                let since = match non_empty(&args.since).map(|s| queue_view::parse_since(s, now)) {
                    Some(Ok(t)) => Some(t),
                    Some(Err(msg)) => return invalid(msg),
                    None => None,
                };
                let target = match non_empty(&args.target) {
                    Some(raw) => match self.machine_id(A, raw).await {
                        Ok(id) => Some(id),
                        Err(refusal) => return refusal,
                    },
                    None => None,
                };
                let (path, acts, truncated) = match self.list_all(true).await {
                    Ok(a) => a,
                    Err(e) => return upstream(e),
                };
                let filter = Filter {
                    status: non_empty(&args.status).map(String::from),
                    study: non_empty(&args.study_id)
                        .or_else(|| non_empty(&args.study))
                        .map(String::from),
                    queue: non_empty(&args.queue).map(String::from),
                    target,
                    since,
                };
                let namespace = if path == WORKER_ACTIVITIES_READ {
                    "gpu-jobs"
                } else {
                    DEFAULT_RUNS_NAMESPACE
                };
                let rows = queue_view::select(&acts, &filter, limit);
                let jobs: Vec<Value> = rows
                    .iter()
                    .map(|r| queue_view::summary(r, now, false))
                    .collect();
                ToolResult::ok(envelope_ok(
                    "research",
                    A,
                    json!({ "namespace": namespace, "count": jobs.len(), "fetched": acts.len(), "truncated": truncated, "data": jobs }),
                ))
            }

            "cancel" => {
                let Some(id) = non_empty(&args.id) else {
                    return invalid("id required for jobs cancel".into());
                };
                let reason = non_empty(&args.reason)
                    .or_else(|| {
                        args.body
                            .as_ref()
                            .and_then(|b| b.get("reason"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("cancelled via mcp");
                let mut headers: Vec<(&str, String)> = Vec::new();
                if let Some(k) = idem {
                    headers.push(("Idempotency-Key", k.to_string()));
                }
                match self
                    .on_job(
                        Method::POST,
                        id,
                        non_empty(&args.run_id),
                        "/cancel",
                        Some(json!({ "reason": reason })),
                        &headers,
                    )
                    .await
                {
                    Ok(body) => ToolResult::ok(envelope_ok("research", A, body)),
                    Err(e) => upstream(e),
                }
            }

            "submit" => {
                let class = match validate_queue_class(args.class.as_deref()) {
                    Ok(c) => c,
                    Err(msg) => {
                        return ToolResult::ok(envelope_err("research", A, "INVALID_ARGS", msg));
                    }
                };
                let target = match validate_queue_target(args.target.as_deref()) {
                    Ok(t) => t,
                    Err(msg) => {
                        return ToolResult::ok(envelope_err("research", A, "INVALID_ARGS", msg));
                    }
                };
                let target = match self.machine_id(A, &target).await {
                    Ok(id) => id,
                    Err(refusal) => return refusal,
                };
                let command = non_empty(&args.command).or_else(|| {
                    args.body
                        .as_ref()
                        .and_then(|b| b.get("command"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });
                let Some(command) = command else {
                    return ToolResult::ok(envelope_err(
                        "research",
                        A,
                        "INVALID_ARGS",
                        "command required for jobs submit",
                    ));
                };
                if let Some(secs) = args.max_compute_seconds {
                    if secs <= 0 {
                        return ToolResult::ok(envelope_err(
                            "research",
                            A,
                            "INVALID_ARGS",
                            "max_compute_seconds must be > 0",
                        ));
                    }
                }
                if let Some(mem) = args.memory_gb {
                    if mem <= 0.0 || !mem.is_finite() {
                        return ToolResult::ok(envelope_err(
                            "research",
                            A,
                            "INVALID_ARGS",
                            "memory_gb must be > 0",
                        ));
                    }
                }
                if let Some(disk) = args.disk_gb {
                    if disk <= 0.0 || !disk.is_finite() {
                        return ToolResult::ok(envelope_err(
                            "research",
                            A,
                            "INVALID_ARGS",
                            "disk_gb must be > 0",
                        ));
                    }
                }

                let activity_id = non_empty(&args.id)
                    .map(str::to_string)
                    .unwrap_or_else(next_gpu_job_id);
                let run_id = non_empty(&args.run_id)
                    .map(str::to_string)
                    .unwrap_or_else(|| activity_id.clone());
                let task_queue = format!("queue:{target}.{class}");
                let activity_type = non_empty(&args.kind).unwrap_or("hanzod.run");

                let mut input = args
                    .body
                    .as_ref()
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_else(Map::new);
                input.insert("command".into(), json!(command));
                input.insert("class".into(), json!(class));
                input.insert("target".into(), json!(target));
                if let Some(v) = non_empty(&args.required_backend) {
                    input.insert("required_backend".into(), json!(v));
                }
                if let Some(v) = args.memory_gb {
                    input.insert("memory_gb".into(), json!(v));
                }
                if let Some(v) = args.disk_gb {
                    input.insert("disk_gb".into(), json!(v));
                }
                if let Some(v) = args.max_compute_seconds {
                    input.insert("max_compute_seconds".into(), json!(v));
                }
                if let Some(v) = non_empty(&args.candidate_id) {
                    input.insert("candidate_id".into(), json!(v));
                }
                if let Some(v) = non_empty(&args.study_id) {
                    input.insert("study_id".into(), json!(v));
                }
                if let Some(v) = non_empty(&args.benchmark) {
                    input.insert("benchmark".into(), json!(v));
                }
                if let Some(v) = args.sync_cloud {
                    input.insert("sync_cloud".into(), json!(v));
                }
                if let Some(raw) = &args.artifact_paths {
                    match queue_view::artifact_paths(raw) {
                        Ok(paths) if !paths.is_empty() => {
                            input.insert("artifact_paths".into(), json!(paths));
                        }
                        Ok(_) => {}
                        Err(msg) => {
                            return invalid(msg);
                        }
                    }
                }
                if let Some(v) = non_empty(&args.project) {
                    input.insert("project".into(), json!(v));
                }
                stamp_provenance_obj(&mut input, prov);

                if let Some(system) = non_empty(&args.system) {
                    input.insert("system".into(), json!(system));
                }
                if let Err(e) =
                    science::prepare_job(&mut input, activity_type, args.scientist.as_ref())
                {
                    return ToolResult::ok(envelope_err("research", A, "INVALID_ARGS", e));
                }
                let mut payload = Map::new();
                payload.insert("activityId".into(), json!(activity_id));
                payload.insert("runId".into(), json!(run_id));
                payload.insert("activityType".into(), json!({ "name": activity_type }));
                payload.insert("taskQueue".into(), json!(task_queue));
                payload.insert("input".into(), Value::Object(input));
                if let Some(secs) = args.max_compute_seconds {
                    payload.insert("startToCloseTimeout".into(), json!(format!("{secs}s")));
                }

                self.call_json(
                    A,
                    Method::POST,
                    FLOW_ACTIVITIES_PATH,
                    Some(Value::Object(payload)),
                    idem,
                )
                .await
            }

            other => ToolResult::ok(envelope_err(
                "research",
                A,
                "INVALID_ARGS",
                super::super::no_verb("jobs", other, JOBS_VERBS, JOBS_MEANT),
            )),
        }
    }

    /// `machines`: the linked compute machines, `{count, data}` as `hanzo science machines` prints them.
    pub(super) async fn execute_machines(&self, args: &ResearchArgs) -> ToolResult {
        match self
            .api
            .call(Method::GET, FLEET_WORKERS_PATH, None, &[])
            .await
        {
            Ok(answer) => {
                let body = apply_limit(answer.body, args.limit);
                let rows = counted(&body, &["workers", "data", "machines"], json!({}));
                ToolResult::ok(envelope_ok("research", "machines", rows))
            }
            Err(e) => refused("research", "machines", &e).unwrap_or_else(|| {
                ToolResult::ok(envelope_err(
                    "research",
                    "machines",
                    "UPSTREAM",
                    e.to_string(),
                ))
            }),
        }
    }

    /// `schedule`: recurring jobs in the Science queue. `list` (the default), `create`, `describe`,
    /// `trigger`, `pause`, `resume`, `delete`; the verbs `hanzo-research schedule` has.
    pub(super) async fn execute_schedule(&self, args: &ResearchArgs) -> ToolResult {
        const A: &str = "schedule";
        let sub = non_empty(&args.subaction)
            .map(str::to_lowercase)
            .unwrap_or_else(|| "list".to_string());
        let idem = non_empty(&args.idempotency_key);
        let refuse = |msg: String| ToolResult::ok(envelope_err("research", A, "INVALID_ARGS", msg));
        match sub.as_str() {
            "list" => {
                self.call_json(A, Method::GET, FLOW_SCHEDULES_PATH, None, None)
                    .await
            }
            "create" => match args.body.clone().filter(Value::is_object) {
                Some(mut payload) => {
                    // `queue:<machine>.<class>`: a name in the machine slot becomes the device id.
                    let queue = payload["taskQueue"]
                        .as_str()
                        .and_then(queue_view::queue_machine);
                    if let Some((machine, class)) = queue {
                        match self.machine_id(A, &machine).await {
                            Ok(id) => payload["taskQueue"] = json!(format!("queue:{id}.{class}")),
                            Err(refusal) => return refusal,
                        }
                    }
                    self.call_json(A, Method::POST, FLOW_SCHEDULES_PATH, Some(payload), idem)
                        .await
                }
                None => refuse("body object required for schedule create".to_string()),
            },
            "describe" | "trigger" | "pause" | "resume" | "delete" => {
                let Some(id) = non_empty(&args.id) else {
                    return refuse(format!("id required for schedule {sub}"));
                };
                let path = format!("{FLOW_SCHEDULES_PATH}/{}", encode_component(id));
                match sub.as_str() {
                    "describe" => self.call_json(A, Method::GET, &path, None, None).await,
                    "delete" => self.call_json(A, Method::DELETE, &path, None, idem).await,
                    "resume" => {
                        let path = format!("{path}/unpause");
                        self.call_json(A, Method::POST, &path, Some(json!({})), idem)
                            .await
                    }
                    "pause" => {
                        let path = format!("{path}/pause");
                        let note = non_empty(&args.reason).unwrap_or_default();
                        self.call_json(A, Method::POST, &path, Some(json!({ "note": note })), idem)
                            .await
                    }
                    _ => {
                        let path = format!("{path}/trigger");
                        let request_id = idem.map(str::to_string).unwrap_or_else(next_gpu_job_id);
                        self.call_json(
                            A,
                            Method::POST,
                            &path,
                            Some(json!({ "requestId": request_id })),
                            idem,
                        )
                        .await
                    }
                }
            }
            other => refuse(super::super::no_verb(
                "schedule",
                other,
                SCHEDULE_VERBS,
                SCHEDULE_MEANT,
            )),
        }
    }

    pub(super) async fn execute_dispatch(&self, args: &ResearchArgs) -> ToolResult {
        if let Some(sub) = non_empty(&args.subaction) {
            let hint = if sub.eq_ignore_ascii_case("cancel") {
                "; use the `cancel` action"
            } else {
                ""
            };
            return ToolResult::ok(envelope_err(
                "research",
                "dispatch",
                "INVALID_ARGS",
                format!("dispatch: no verb `{sub}`{hint}. Dispatch takes no subaction"),
            ));
        }

        let body_str = |key: &str| -> Option<&str> {
            args.body
                .as_ref()
                .and_then(|b| b.get(key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };

        let kind = match validate_dispatch_kind(non_empty(&args.kind).or_else(|| body_str("kind")))
        {
            Ok(k) => k,
            Err(msg) => {
                return ToolResult::ok(envelope_err("research", "dispatch", "INVALID_ARGS", msg));
            }
        };
        let Some(command) = non_empty(&args.command).or_else(|| body_str("command")) else {
            return ToolResult::ok(envelope_err(
                "research",
                "dispatch",
                "INVALID_ARGS",
                "command required for dispatch",
            ));
        };

        let raw_budget = args
            .budget_micro_usd
            .as_ref()
            .or_else(|| args.body.as_ref().and_then(|b| b.get("budget_micro_usd")));
        let budget_micro_usd = match positive_i64_field("budget_micro_usd", raw_budget) {
            Ok(v) => v,
            Err(msg) => {
                return ToolResult::ok(envelope_err("research", "dispatch", "INVALID_ARGS", msg));
            }
        };

        let raw_timeout = args
            .timeout_seconds
            .as_ref()
            .or_else(|| args.body.as_ref().and_then(|b| b.get("timeout_seconds")));
        let timeout_seconds = match positive_i64_field("timeout_seconds", raw_timeout) {
            Ok(v) => v,
            Err(msg) => {
                return ToolResult::ok(envelope_err("research", "dispatch", "INVALID_ARGS", msg));
            }
        };

        let repo = non_empty(&args.repo).or_else(|| body_str("repo"));
        let git_ref = non_empty(&args.git_ref).or_else(|| body_str("ref"));
        let study_id = non_empty(&args.study_id)
            .or_else(|| non_empty(&args.study))
            .or_else(|| body_str("study_id"));
        let experiment_id = non_empty(&args.experiment_id).or_else(|| body_str("experiment_id"));
        let idem = non_empty(&args.idempotency_key).or_else(|| body_str("idempotency_key"));

        let mut payload = args
            .body
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(Map::new);
        payload.insert("kind".into(), json!(kind));
        payload.insert("command".into(), json!(command));
        if let Some(v) = repo {
            payload.insert("repo".into(), json!(v));
        }
        if let Some(v) = git_ref {
            payload.insert("ref".into(), json!(v));
        }
        if let Some(v) = study_id {
            payload.insert("study_id".into(), json!(v));
        }
        if let Some(v) = experiment_id {
            payload.insert("experiment_id".into(), json!(v));
        }
        if let Some(v) = budget_micro_usd {
            payload.insert("budget_micro_usd".into(), json!(v));
        }
        if let Some(v) = timeout_seconds {
            payload.insert("timeout_seconds".into(), json!(v));
        }
        if let Some(v) = idem {
            payload.insert("idempotency_key".into(), json!(v));
        }

        self.call_json(
            "dispatch",
            Method::POST,
            RESEARCH_DISPATCH_PATH,
            Some(Value::Object(payload)),
            idem,
        )
        .await
    }

    pub(super) async fn execute_dispatch_cancel(&self, args: &ResearchArgs) -> ToolResult {
        const A: &str = "cancel";
        let id = match validate_dispatch_id(non_empty(&args.id).or_else(|| non_empty(&args.run_id)))
        {
            Ok(id) => id,
            Err(msg) => {
                return ToolResult::ok(envelope_err("research", A, "INVALID_ARGS", msg));
            }
        };

        let mut body = Map::new();
        let reason = non_empty(&args.reason).or_else(|| {
            args.body
                .as_ref()
                .and_then(|b| b.get("reason"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
        if let Some(r) = reason {
            body.insert("reason".into(), json!(r));
        }
        let path = format!("{RESEARCH_DISPATCH_PATH}/{}/cancel", encode_component(id));
        self.call_json(
            A,
            Method::POST,
            &path,
            Some(Value::Object(body)),
            non_empty(&args.idempotency_key),
        )
        .await
    }
}
