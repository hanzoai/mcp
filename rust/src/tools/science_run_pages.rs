//! Reconcile an entire Science run listing before releasing an aggregate.
//! Limits bound the work for a buggy endpoint. A series of pages is not an
//! atomic snapshot. Reject every detectable change in membership or census.
use serde_json::Value;
use std::collections::BTreeSet;

const MAX_PAGES: usize = 256;
const MAX_ROWS: usize = MAX_PAGES * 200;
const STATES: [&str; 4] = ["complete", "partial", "unknown", "inconsistent"];

#[derive(Default)]
pub(super) struct RunPages {
    total: Option<u64>,
    census: Option<[u64; 4]>,
    counts: [u64; 4],
    ids: BTreeSet<(String, String)>,
    cursors: BTreeSet<String>,
    done: bool,
}

type Checked<T> = Result<T, &'static str>;

fn count(body: &Value) -> Checked<Option<u64>> {
    body.get("total")
        .map(|v| v.as_u64().ok_or("invalid run total"))
        .transpose()
}

fn census(body: &Value) -> Checked<Option<[u64; 4]>> {
    let Some(value) = body.get("completion") else {
        return Ok(None);
    };
    let map = value.as_object().ok_or("invalid completion census")?;
    if map.keys().any(|k| !STATES.contains(&k.as_str())) {
        return Err("unsupported completion state");
    }
    let mut result = [0; 4];
    for (idx, key) in STATES.iter().enumerate() {
        if let Some(v) = map.get(*key) {
            result[idx] = v.as_u64().ok_or("invalid completion count")?;
        }
    }
    Ok(Some(result))
}

fn verify_envelope(body: &Value) -> Checked<()> {
    if body.get("ok").is_some_and(|ok| ok != true) || !body["error"].is_null() {
        return Err("run page reports a failure");
    }
    for field in [
        "has_more",
        "hasMore",
        "next_cursor",
        "nextCursor",
        "nextPageToken",
        "next_page_token",
        "cursor",
        "truncated",
        "partial",
    ] {
        if !matches!(
            body.get(field),
            None | Some(Value::Null | Value::Bool(false))
        ) {
            return Err("unsupported run continuation or partial results");
        }
    }
    Ok(())
}

impl RunPages {
    /// Accept only one complete uncounted legacy page when explicitly allowed.
    /// On error the caller must discard this stream and any accumulated rows.
    pub(super) fn take(
        &mut self,
        mut body: Value,
        legacy: bool,
    ) -> Checked<(Vec<Value>, Option<String>)> {
        if self.done {
            return Err("unexpected page after final run");
        }
        verify_envelope(&body)?;
        if body.get("upstream").is_some() {
            if ["total", "count", "next", "completion", "data", "runs"]
                .iter()
                .any(|k| body.get(*k).is_some())
            {
                return Err("ambiguous wrapped run page");
            }
            body = body["upstream"].take();
            verify_envelope(&body)?;
        }
        let total = count(&body)?;
        let reported = body
            .get("count")
            .map(|v| v.as_u64().ok_or("invalid run count"))
            .transpose()?;
        let census = census(&body)?;
        let next = match body.get("next") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if !s.trim().is_empty() && s.len() <= 8192 => Some(s.clone()),
            _ => return Err("invalid run cursor"),
        };
        if self.cursors.is_empty() {
            self.total = total;
            self.census = census;
        } else if self.total != total || self.census != census {
            return Err("run total or completion census changed between pages");
        }
        let rows = match body {
            Value::Array(rows) if legacy => rows,
            Value::Object(mut object) => match (object.remove("data"), object.remove("runs")) {
                (Some(Value::Array(rows)), None) | (None, Some(Value::Array(rows))) => rows,
                (Some(Value::Null), None) if total == Some(0) => vec![],
                _ => return Err("missing or ambiguous run list"),
            },
            _ => return Err("invalid run page"),
        };
        if reported.is_some_and(|n| n != rows.len() as u64 && Some(n) != total) {
            return Err("inconsistent run count");
        }
        if total.is_none() && (!legacy || next.is_some() || rows.len() >= 100) {
            return Err("missing run total");
        }
        let expected = total.unwrap_or(rows.len() as u64);
        if expected > MAX_ROWS as u64 || self.ids.len() + rows.len() > MAX_ROWS {
            return Err("run listing too large, narrow the query");
        }
        if rows.is_empty() && (next.is_some() || !self.cursors.is_empty()) {
            return Err("empty continuation page");
        }
        for row in &rows {
            let id = row
                .get("id")
                .or_else(|| row.get("run_id"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or("missing run id")?;
            let project = match row.get("project") {
                Some(Value::String(p)) => p.as_str(),
                None => "",
                _ => return Err("invalid run project"),
            };
            if !self.ids.insert((project.to_string(), id.to_string())) {
                return Err("duplicate project and run id in listing");
            }
            if census.is_some() {
                let state = STATES
                    .iter()
                    .position(|s| row["completion"] == *s)
                    .ok_or("run does not declare a valid completion")?;
                self.counts[state] += 1;
            }
        }
        let seen = self.ids.len() as u64;
        if let Some(cursor) = &next {
            if seen >= expected
                || !self.cursors.insert(cursor.clone())
                || self.cursors.len() >= MAX_PAGES
            {
                return Err("repeated or inconsistent run cursor");
            }
        } else {
            if seen != expected || self.census.is_some_and(|c| c != self.counts) {
                return Err("incomplete run listing or inconsistent completion census");
            }
            self.done = true;
        }
        Ok((rows, next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn uses_project_scoped_ids_and_reconciles_census() {
        let mut pages = RunPages::default();
        let a = json!({"total":2,"next":"a +/=","completion":{"complete":1,"unknown":1},
                      "data":[{"project":"p","id":"x","completion":"complete"}]});
        let b = json!({"total":2,"completion":{"complete":1,"unknown":1},
                      "data":[{"project":"q","id":"x","completion":"unknown"}]});
        assert_eq!(pages.take(a, false).unwrap().1.as_deref(), Some("a +/="));
        assert_eq!(pages.take(b.clone(), false).unwrap().1, None);
        assert!(pages.take(b, false).is_err());
    }

    #[test]
    fn uncounted_legacy_page_is_explicit_and_small() {
        for v in [
            json!([{"id":"x"}]),
            json!({"data":[{"id":"x"}]}),
            json!({"upstream":{"runs":[{"run_id":"x"}]}}),
        ] {
            assert!(RunPages::default().take(v.clone(), false).is_err());
            assert_eq!(RunPages::default().take(v, true).unwrap().0.len(), 1);
        }
        assert!(RunPages::default()
            .take(json!({"total":0,"data":null}), false)
            .is_ok());
        let full: Vec<_> = (0..100).map(|i| json!({"id":i.to_string()})).collect();
        assert!(RunPages::default().take(json!(full), true).is_err());
    }

    #[test]
    fn rejects_count_drift_gaps_duplicates_and_cycles() {
        for b in [
            json!({"total":4,"data":[{"id":"b"}],"next":"next"}),
            json!({"total":3,"data":[{"id":"b"}]}),
            json!({"total":3,"data":[{"id":"a"},{"id":"b"}]}),
            json!({"total":3,"data":[{"id":"b"}],"next":"a"}),
            json!({"total":3,"data":[],"next":"b"}),
            json!({"data":[{"id":"b"},{"id":"c"}]}),
            json!({"total":3,"completion":{},"data":[{"id":"b"},{"id":"c"}]}),
        ] {
            let mut pages = RunPages::default();
            pages
                .take(json!({"total":3,"data":[{"id":"a"}],"next":"a"}), true)
                .unwrap();
            assert!(pages.take(b.clone(), true).is_err(), "accepted {b}");
        }
    }

    #[test]
    fn rejects_malformed_ambiguous_or_truncated_payloads() {
        for page in [
            json!({"ok":false,"data":[]}),
            json!({"total":1,"data":[]}),
            json!({"total":0}),
            json!({"data":null}),
            json!({"data":[{}]}),
            json!({"total":1,"data":[{"id":"a"}],"next":"extra"}),
            json!({"data":[{"id":"a"}],"next":"unknown-total"}),
            json!({"data":[{"id":"a"}],"next":false}),
            json!({"data":[{"id":"a"}],"next":"  "}),
            json!({"ok":0,"data":[]}),
            json!({"data":[],"count":4}),
            json!({"data":[],"next_page_token":"lost"}),
            json!({"data":[],"nextPageToken":"lost"}),
            json!({"total":"2","data":[]}),
            json!({"data":[],"hasMore":true}),
            json!({"data":[],"nextCursor":"c"}),
            json!({"data":[],"runs":[]}),
            json!({"upstream":{"data":[]},"next":"lost"}),
            json!({"total":51201,"data":[{"id":"a"}],"next":"b"}),
            json!({"total":1,"data":[{"id":"x","completion":"unknown"}],"completion":{"complete":1}}),
        ] {
            assert!(
                RunPages::default().take(page.clone(), true).is_err(),
                "accepted {page}"
            );
        }
    }
}
