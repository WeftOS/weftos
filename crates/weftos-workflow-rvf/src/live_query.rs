//! Read-only views of a live world, and vector search.

use std::cmp::Reverse;

use rvf_runtime::QueryOptions;
use serde_json::Value;

use crate::embedder::{LocalHashEmbedder, TextEmbedder};
use crate::live_types::*;
use crate::live_world::LiveRvfWorld;

/// Most hits one search can ask for.
pub const MAX_TOP_K: usize = 1000;

fn run_nanos(run: &LiveRun) -> i64 {
    run.created_at.timestamp_nanos_opt().unwrap_or(i64::MAX)
}

fn parse_run_cursor(cursor: &str) -> LiveResult<(i64, String)> {
    cursor
        .split_once(':')
        .and_then(|(nanos, id)| Some((nanos.parse().ok()?, id.to_string())))
        .ok_or_else(|| LiveWorldError::BadRequest(format!("unrecognised runs cursor: {cursor}")))
}

impl LiveRvfWorld {
    pub fn get_run(&self, run_id: &str, resolve_data: Option<&str>) -> LiveResult<LiveRun> {
        let mut run =
            self.state().runs.get(run_id).cloned().ok_or_else(|| {
                LiveWorldError::NotFound(format!("Workflow run not found: {run_id}"))
            })?;
        if resolve_data == Some("none") {
            run.input = None;
            run.output = None;
            run.dynamic_workflow_code = None;
        }
        Ok(run)
    }

    /// One page of runs, newest first, and the cursor of the next page if
    /// there is one. `cursor` is what an earlier call returned.
    ///
    /// # Errors
    ///
    /// Refuses a `cursor` this method did not produce.
    pub fn list_runs(
        &self,
        workflow_name: Option<&str>,
        statuses: Option<&[String]>,
        cursor: Option<&str>,
        limit: usize,
        resolve_data: Option<&str>,
    ) -> LiveResult<(Vec<LiveRun>, Option<String>)> {
        let after = cursor.map(parse_run_cursor).transpose()?;
        let mut runs: Vec<LiveRun> = self
            .state()
            .runs
            .values()
            .filter(|r| {
                if let Some(wn) = workflow_name {
                    if r.workflow_name != wn {
                        return false;
                    }
                }
                if let Some(sts) = statuses {
                    if !sts.is_empty() && !sts.iter().any(|s| s == &r.status) {
                        return false;
                    }
                }
                // Keyset paging: a run that changes status between two pages
                // does not shift the rest.
                after.as_ref().is_none_or(|(nanos, id)| {
                    (Reverse(run_nanos(r)), r.run_id.as_str()) > (Reverse(*nanos), id.as_str())
                })
            })
            .cloned()
            .collect();
        runs.sort_by(|a, b| {
            (Reverse(run_nanos(a)), &a.run_id).cmp(&(Reverse(run_nanos(b)), &b.run_id))
        });
        let limit = limit.max(1);
        let has_more = runs.len() > limit;
        runs.truncate(limit);
        let next = runs
            .last()
            .filter(|_| has_more)
            .map(|r| format!("{}:{}", run_nanos(r), r.run_id));
        if resolve_data == Some("none") {
            for r in &mut runs {
                r.input = None;
                r.output = None;
                r.dynamic_workflow_code = None;
            }
        }
        Ok((runs, next))
    }

    pub fn get_step(
        &self,
        run_id: &str,
        step_id: &str,
        resolve_data: Option<&str>,
    ) -> LiveResult<LiveStep> {
        let mut step = self
            .state()
            .steps_by_run
            .get(run_id)
            .and_then(|m| m.get(step_id))
            .cloned()
            .ok_or_else(|| {
                LiveWorldError::NotFound(format!("Step not found: {run_id}/{step_id}"))
            })?;
        if resolve_data == Some("none") {
            step.input = None;
            step.output = None;
        }
        Ok(step)
    }

    pub fn list_steps(&self, run_id: &str, resolve_data: Option<&str>) -> Vec<LiveStep> {
        let mut steps: Vec<LiveStep> = self
            .state()
            .steps_by_run
            .get(run_id)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        steps.sort_by_key(|s| s.created_at);
        if resolve_data == Some("none") {
            for s in &mut steps {
                s.input = None;
                s.output = None;
            }
        }
        steps
    }

    pub fn get_event(&self, run_id: &str, event_id: &str) -> LiveResult<LiveEvent> {
        self.state()
            .events_by_run
            .get(run_id)
            .and_then(|evs| evs.iter().find(|e| e.event_id == event_id))
            .cloned()
            .ok_or_else(|| {
                LiveWorldError::NotFound(format!("Event not found: {run_id}/{event_id}"))
            })
    }

    pub fn list_events(
        &self,
        run_id: &str,
        cursor: Option<&str>,
        limit: Option<usize>,
        sort_order: Option<&str>,
        resolve_data: Option<&str>,
    ) -> LiveResult<(Vec<LiveEvent>, Option<String>, bool, EventLogSnapshot)> {
        let run =
            self.state().runs.get(run_id).ok_or_else(|| {
                LiveWorldError::NotFound(format!("Workflow run not found: {run_id}"))
            })?;
        let snapshot = EventLogSnapshot {
            seq: run.seq,
            seq_in_band: run.seq_in_band,
        };

        let mut evs: Vec<LiveEvent> = self
            .state()
            .events_by_run
            .get(run_id)
            .cloned()
            .unwrap_or_default();

        if sort_order == Some("desc") {
            evs.reverse();
        }

        if let Some(cur) = cursor {
            if let Some(pos) = evs.iter().position(|e| e.event_id == cur) {
                evs = evs.split_off(pos + 1);
            }
        }

        let has_more;
        if let Some(lim) = limit {
            if evs.len() > lim {
                evs.truncate(lim);
                has_more = true;
            } else {
                has_more = false;
            }
        } else {
            has_more = false;
        }

        let next_cursor = if has_more {
            evs.last().map(|e| e.event_id.clone())
        } else {
            None
        };

        // Respect `resolveData`: `'none'` strips eventData; `'skip-step-inputs'` strips step_created.input only
        match resolve_data {
            Some("none") => {
                for ev in &mut evs {
                    ev.event_data = None;
                }
            }
            Some("skip-step-inputs") => {
                for ev in &mut evs {
                    if ev.event_type == "step_created" {
                        if let Some(Value::Object(ref mut obj)) = ev.event_data {
                            obj.remove("input");
                        }
                    }
                }
            }
            _ => {}
        }

        Ok((evs, next_cursor, has_more, snapshot))
    }

    pub fn list_events_by_correlation_id(
        &self,
        correlation_id: &str,
        resolve_data: Option<&str>,
    ) -> Vec<LiveEvent> {
        let mut out = Vec::new();
        for evs in self.state().events_by_run.values() {
            for ev in evs {
                if ev.correlation_id.as_deref() == Some(correlation_id) {
                    let mut c = ev.clone();
                    if resolve_data == Some("none") {
                        c.event_data = None;
                    }
                    out.push(c);
                }
            }
        }
        out.sort_by_key(|e| e.created_at);
        out
    }

    pub fn get_hook(&self, hook_id: &str) -> LiveResult<LiveHook> {
        self.state()
            .hooks
            .get(hook_id)
            .cloned()
            .ok_or_else(|| LiveWorldError::HookNotFound(format!("Hook not found: {hook_id}")))
    }

    pub fn get_hook_by_token(&self, token: &str) -> LiveResult<LiveHook> {
        let hook_id = self.state().hook_token_index.get(token).ok_or_else(|| {
            LiveWorldError::HookNotFound(format!("Hook not found for token: {token}"))
        })?;
        self.get_hook(hook_id)
    }

    pub fn list_hooks(&self, run_id: Option<&str>) -> Vec<LiveHook> {
        let mut hooks: Vec<LiveHook> = self
            .state()
            .hooks
            .values()
            .filter(|h| run_id.is_none_or(|rid| h.run_id == rid))
            .cloned()
            .collect();
        hooks.sort_by_key(|h| h.created_at);
        hooks
    }

    pub fn stream_get_chunks(
        &self,
        run_id: &str,
        name: &str,
        start_index: usize,
    ) -> (Vec<LiveStreamChunk>, bool) {
        let key = format!("{run_id}::{name}");
        match self.state().streams.get(&key) {
            Some(s) => {
                let slice = if start_index < s.chunks.len() {
                    s.chunks[start_index..].to_vec()
                } else {
                    Vec::new()
                };
                (slice, s.closed)
            }
            None => (Vec::new(), false),
        }
    }

    pub fn stream_list(&self, run_id: &str) -> Vec<String> {
        let mut names: Vec<String> = self
            .state()
            .streams
            .values()
            .filter(|s| s.run_id == run_id)
            .map(|s| s.name.clone())
            .collect();
        names.sort();
        names
    }

    /// Live multi-engine semantic search directly over the `.rvf` container's workflows & steps:
    /// - `SearchEngine::Hnsw`: `rvf-runtime` progressive HNSW index
    /// - `SearchEngine::RabitQ`: `rvf-runtime` 1-bit RaBitQ binary scan + exact f32 rescore
    /// - `SearchEngine::DiskAnn`: `ruvector-diskann` Vamana graph index
    pub fn search(
        &mut self,
        query_text: &str,
        engine: SearchEngine,
        top_k: usize,
        record_kind: Option<&str>,
        status: Option<&str>,
    ) -> LiveResult<Vec<LiveSearchHit>> {
        if self.state().vector_meta.is_empty() {
            return Ok(Vec::new());
        }

        let top_k = top_k.clamp(1, MAX_TOP_K);
        let query_vec = LocalHashEmbedder::default().embed(query_text);
        let oversample_k = top_k
            .saturating_mul(4)
            .min(self.state().vector_meta.len())
            .max(1);

        let pairs: Vec<(u64, f32)> = match engine {
            SearchEngine::Hnsw => {
                let qopts = QueryOptions::default();
                self.store()
                    .query(&query_vec, oversample_k, &qopts)?
                    .into_iter()
                    .map(|r| (r.id, r.distance))
                    .collect()
            }
            SearchEngine::RabitQ => {
                let qopts = QueryOptions {
                    rabitq: true,
                    rabitq_oversample: 4,
                    ..Default::default()
                };
                self.store()
                    .query(&query_vec, oversample_k, &qopts)?
                    .into_iter()
                    .map(|r| (r.id, r.distance))
                    .collect()
            }
            SearchEngine::DiskAnn => self.diskann_mut().search(&query_vec, oversample_k),
        };

        let mut hits = Vec::new();
        for (vid, dist) in pairs {
            let Some(meta) = self.state().vector_meta.get(&vid) else {
                continue;
            };
            if let Some(rk) = record_kind {
                if meta.record_kind != rk && !meta.record_kind.starts_with(&format!("{rk}_")) {
                    continue;
                }
            }
            if let Some(st) = status {
                if meta.status != st {
                    continue;
                }
            }
            hits.push(LiveSearchHit {
                vector_id: vid,
                engine,
                distance: dist,
                similarity: 1.0 - dist,
                run_id: meta.run_id.clone(),
                step_id: meta.step_id.clone(),
                workflow_name: meta.workflow_name.clone(),
                record_kind: meta.record_kind.clone(),
                status: meta.status.clone(),
                content_text: meta.content_text.clone(),
            });
            if hits.len() >= top_k {
                break;
            }
        }

        Ok(hits)
    }
}
